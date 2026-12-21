//! Not in the pinned client: a sent message's gateway echo checks the gateway socket. When a send's REST answer
//! has come and its `MESSAGE_CREATE` has not come 5 s later while the session is established, the socket may have
//! stopped delivering without closing, which the heartbeat only notices up to ~82 s after the last acknowledgement.
//! The gateway is then asked to probe the socket with a heartbeat: when nothing at all is read from it within 5 s, the
//! socket is closed and the session resumed. At most one in 30 s; nothing while the gateway is not established.

use super::Root;
use crate::net::Request;
use dc_state::Id;
use gpui::Context;
use serde_json::Value;
use std::time::{Duration, Instant};
use tracing::info;

/// How long the echo may take after the REST answer.
const ECHO_WAIT: Duration = Duration::from_secs(5);
/// How long the probe waits for anything to be read, as long as the expedited heartbeat of `NetworkOnline` (module
/// 225123) waits for its ACK.
const EXPEDITE_TIMEOUT: Duration = Duration::from_secs(5);
/// At most one expedited heartbeat for late echoes in this long.
const EXPEDITE_EVERY: Duration = Duration::from_secs(30);
/// Sends watched at once; one beyond them is not watched.
const MAX_WATCHED: usize = 16;

#[derive(Default)]
pub(super) struct EchoWatch {
    /// READY or RESUMED came and the gateway has not closed since.
    established: bool,
    /// Sends whose REST answer came before their echo: the nonce and the message's id.
    waiting: Vec<(String, Option<Id>)>,
    last_expedite: Option<Instant>,
}

impl EchoWatch {
    /// The gateway session opened or closed. A closed one resumes, and the resume replays the missed echoes.
    fn connection(&mut self, established: bool) {
        self.established = established;
        if !established {
            self.waiting.clear();
        }
    }

    /// The REST answer of a send came, its echo not yet: whether it is watched.
    fn answered(&mut self, nonce: &str, id: Option<Id>) -> bool {
        if !self.established || self.waiting.len() >= MAX_WATCHED {
            return false;
        }
        self.waiting.push((nonce.to_owned(), id));
        true
    }

    /// A `MESSAGE_CREATE` came: the echo of a watched send, by nonce or id, ends its watch.
    fn message(&mut self, nonce: Option<&str>, id: Option<Id>) {
        self.waiting.retain(|(watched, watched_id)| {
            Some(watched.as_str()) != nonce && (id.is_none() || *watched_id != id)
        });
    }

    /// The wait of `nonce` is over and its echo has not come: whether an expedited heartbeat goes out now. A watch
    /// that a closed session dropped ends here with nothing.
    fn expired(&mut self, nonce: &str, now: Instant) -> bool {
        let Some(at) = self.waiting.iter().position(|(watched, _)| watched == nonce) else {
            return false;
        };
        self.waiting.remove(at);
        if self
            .last_expedite
            .is_some_and(|last| now.saturating_duration_since(last) < EXPEDITE_EVERY)
        {
            return false;
        }
        self.last_expedite = Some(now);
        true
    }
}

impl Root {
    /// `Update::GatewayConnected`.
    pub(super) fn echo_watch_connection(&mut self, established: bool) {
        self.echo_watch.connection(established);
    }

    /// A `MESSAGE_CREATE`, from the gateway or a send's REST answer.
    pub(super) fn echo_watch_message(&mut self, data: &Value) {
        if self.echo_watch.waiting.is_empty() {
            return;
        }
        let nonce = match &data["nonce"] {
            Value::String(nonce) => Some(nonce.clone()),
            Value::Number(nonce) => Some(nonce.to_string()),
            _ => None,
        };
        let id = data["id"].as_str().and_then(|id| id.parse().ok());
        self.echo_watch.message(nonce.as_deref(), id);
    }

    /// A send's REST answer came before its echo (`send_finished`): the echo has 5 s.
    pub(super) fn watch_echo(&mut self, nonce: &str, id: Option<Id>, cx: &mut Context<Self>) {
        if !self.echo_watch.answered(nonce, id) {
            return;
        }
        let nonce = nonce.to_owned();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ECHO_WAIT).await;
            let _ = this.update(cx, |this, cx| {
                let now = cx.background_executor().now();
                if this.echo_watch.expired(&nonce, now) {
                    info!("gateway: a sent message's echo did not come in 5 s; expediting a heartbeat");
                    let _ = this
                        .requests
                        .send(Request::GatewayExpedite(EXPEDITE_TIMEOUT));
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch() -> EchoWatch {
        let mut watch = EchoWatch::default();
        watch.connection(true);
        watch
    }

    #[test]
    fn a_late_echo_expedites_once_in_thirty_seconds() {
        let start = Instant::now();
        let mut watch = watch();
        assert!(watch.answered("1", Some(11)));
        assert!(watch.expired("1", start));
        assert!(!watch.expired("1", start), "a watch ends once");
        assert!(watch.answered("2", Some(12)));
        assert!(!watch.expired("2", start + Duration::from_secs(29)));
        assert!(watch.answered("3", Some(13)));
        assert!(watch.expired("3", start + EXPEDITE_EVERY));
    }

    #[test]
    fn an_echo_by_nonce_or_id_ends_the_watch() {
        let now = Instant::now();
        let mut watch = watch();
        watch.answered("1", Some(11));
        watch.answered("2", Some(12));
        watch.answered("3", None);
        watch.message(Some("1"), None);
        watch.message(None, Some(12));
        watch.message(Some("other"), Some(99));
        assert!(!watch.expired("1", now));
        assert!(!watch.expired("2", now));
        assert!(watch.expired("3", now));
    }

    #[test]
    fn nothing_is_watched_or_expedited_while_the_gateway_is_not_established() {
        let now = Instant::now();
        let mut watch = EchoWatch::default();
        assert!(!watch.answered("1", Some(11)));
        watch.connection(true);
        assert!(watch.answered("2", Some(12)));
        // A reconnect drops the watches: the resume replays the echo.
        watch.connection(false);
        assert!(!watch.expired("2", now));
    }

    #[test]
    fn at_most_a_few_sends_are_watched() {
        let mut watch = watch();
        for nonce in 0..MAX_WATCHED {
            assert!(watch.answered(&nonce.to_string(), None));
        }
        assert!(!watch.answered("one more", None));
    }
}
