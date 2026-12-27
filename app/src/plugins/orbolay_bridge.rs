//! OrbolayBridge (`src/equicordplugins/orbolayBridge/index.tsx`, GPL-3.0-or-later): the connection to the Orbolay
//! overlay running on this machine, and what it has been told about the call.

use crate::net::Update;
use dc_state::Id;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message;

pub(crate) const DEFAULT_PORT: u16 = 6888;
/// `Update::Fetched` keys: `true` when the overlay answers and `false` when it is gone, and its commands.
pub(crate) const OPEN_KEY: &str = "orbolay:open";
pub(crate) const COMMAND_KEY: &str = "orbolay:command";
const RETRY: Duration = Duration::from_secs(5);

/// Connects to the overlay on this machine, again and again while it is not there, and carries lines both ways until
/// the sender of `outgoing` is dropped.
pub(crate) async fn run(
    updates: UnboundedSender<Update>,
    port: u16,
    mut outgoing: UnboundedReceiver<String>,
) {
    let fetched = |key: &str, body: Value| {
        let _ = updates.send(Update::Fetched {
            key: key.to_owned(),
            body,
        });
    };
    loop {
        if let Ok((mut socket, _)) =
            tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}")).await
        {
            // Lines meant for a connection that is gone.
            while outgoing.try_recv().is_ok() {}
            fetched(OPEN_KEY, Value::Bool(true));
            loop {
                tokio::select! {
                    message = socket.next() => match message {
                        Some(Ok(Message::Text(text))) => {
                            if let Ok(command) = serde_json::from_str(&text) {
                                fetched(COMMAND_KEY, command);
                            }
                        }
                        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                        Some(Ok(_)) => {}
                    },
                    line = outgoing.recv() => match line {
                        Some(line) => {
                            if socket.send(Message::Text(line.into())).await.is_err() {
                                break;
                            }
                        }
                        None => {
                            let _ = socket.close(None).await;
                            return;
                        }
                    },
                }
            }
            fetched(OPEN_KEY, Value::Bool(false));
        }
        let retry = tokio::time::sleep(RETRY);
        tokio::pin!(retry);
        loop {
            tokio::select! {
                () = &mut retry => break,
                line = outgoing.recv() => if line.is_none() {
                    return;
                },
            }
        }
    }
}

/// The call as the overlay knows it: the channel and what was last said about each person in it.
#[derive(Default)]
pub(crate) struct Told {
    pub(crate) channel: Option<Id>,
    people: HashMap<Id, Value>,
}

impl Told {
    /// The messages that bring the overlay from what it knows to `now`, the channel of the call and the people in it.
    pub(crate) fn catch_up(&mut self, now: Option<(Id, HashMap<Id, Value>)>) -> Vec<Value> {
        let Some((channel, people)) = now else {
            self.people.clear();
            return match self.channel.take() {
                Some(_) => vec![json!({"cmd": "CHANNEL_LEFT"})],
                None => Vec::new(),
            };
        };
        if self.channel != Some(channel) {
            self.channel = Some(channel);
            self.people = people;
            return vec![json!({
                "cmd": "CHANNEL_JOINED",
                "states": self.people.values().collect::<Vec<_>>(),
            })];
        }
        let left = self
            .people
            .keys()
            .filter(|user| !people.contains_key(user))
            .map(|user| json!({"userId": user.to_string(), "channelId": null}));
        let changed = people
            .iter()
            .filter(|(user, state)| self.people.get(user) != Some(state))
            .map(|(_, state)| state.clone());
        let lines = left
            .chain(changed)
            .map(|state| json!({"cmd": "VOICE_STATE_UPDATE", "state": state}))
            .collect();
        self.people = people;
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(user: Id, muted: bool) -> (Id, Value) {
        let state = json!({"userId": user.to_string(), "channelId": "9", "mute": muted});
        (user, state)
    }

    #[test]
    fn the_overlay_hears_of_a_call_and_then_only_of_changes() {
        let mut told = Told::default();
        assert!(told.catch_up(None).is_empty());
        let joined = told.catch_up(Some((9, HashMap::from([person(1, false), person(2, false)]))));
        assert_eq!(joined.len(), 1);
        assert_eq!(joined[0]["cmd"], "CHANNEL_JOINED");
        assert_eq!(joined[0]["states"].as_array().map(Vec::len), Some(2));
        assert!(
            told.catch_up(Some((9, HashMap::from([person(1, false), person(2, false)]))))
                .is_empty()
        );
        let changes = told.catch_up(Some((9, HashMap::from([person(1, true), person(3, false)]))));
        assert_eq!(changes.len(), 3);
        assert_eq!(changes[0]["state"]["userId"], "2");
        assert!(changes[0]["state"]["channelId"].is_null());
        assert!(changes.iter().any(|line| line["state"]["mute"] == true));
        assert!(changes.iter().any(|line| line["state"]["userId"] == "3"));
        // Another channel starts over, and leaving is said once.
        assert_eq!(
            told.catch_up(Some((10, HashMap::new())))[0]["cmd"],
            "CHANNEL_JOINED"
        );
        assert_eq!(told.catch_up(None), [json!({"cmd": "CHANNEL_LEFT"})]);
        assert!(told.catch_up(None).is_empty());
    }

    /// Against a server on this machine: the open and closed notices, lines both ways, and the end with the sender.
    #[test]
    fn lines_go_both_ways_until_the_plugin_is_off() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let (updates, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let (lines, outgoing) = tokio::sync::mpsc::unbounded_channel();
            let bridge = tokio::spawn(run(updates, port, outgoing));
            let (stream, _) = listener.accept().await.unwrap();
            let mut overlay = tokio_tungstenite::accept_async(stream).await.unwrap();
            let mut next = async || match heard.recv().await {
                Some(Update::Fetched { key, body }) => (key, body),
                _ => panic!("the bridge only sends answers"),
            };
            assert_eq!(next().await, (OPEN_KEY.to_owned(), json!(true)));
            lines.send("{\"cmd\":\"CHANNEL_LEFT\"}".to_owned()).unwrap();
            assert_eq!(
                overlay.next().await.unwrap().unwrap(),
                Message::Text("{\"cmd\":\"CHANNEL_LEFT\"}".into())
            );
            overlay
                .send(Message::Text("{\"cmd\":\"TOGGLE_MUTE\"}".into()))
                .await
                .unwrap();
            assert_eq!(
                next().await,
                (COMMAND_KEY.to_owned(), json!({"cmd": "TOGGLE_MUTE"}))
            );
            drop(overlay);
            assert_eq!(next().await, (OPEN_KEY.to_owned(), json!(false)));
            drop(lines);
            tokio::time::timeout(Duration::from_secs(4), bridge)
                .await
                .expect("the bridge ends with its sender")
                .unwrap();
        });
    }
}
