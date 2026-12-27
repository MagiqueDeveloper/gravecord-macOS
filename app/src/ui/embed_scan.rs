//! The scan of other people's embeds for sensitive media (ExplicitMediaManager, module 315538): an embed that waits
//! for its scan is covered, the client asks for the scan once, and after three seconds without an answer the embed is
//! shown as it is (`MESSAGE_EXPLICIT_CONTENT_SCAN_TIMEOUT`). The answer itself comes as a MESSAGE_UPDATE.

use super::Root;
use crate::net::Request;
use dc_state::{Embed, Id, Message};
use gpui::Context;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

/// `setTimeout(..., 3e3)` of module 315538.
const WAIT: Duration = Duration::from_secs(3);
/// Finished waits kept at most; past it they are forgotten and an embed on screen waits once more.
const KEPT: usize = 4096;

/// An embed of a message. Its link is part of the key: an edit that brings another embed is scanned on its own.
type Key = (Id, usize, Option<String>);

#[derive(Default)]
struct Scans {
    /// Whether the wait of an embed is over.
    over: HashMap<Key, bool>,
    /// Embeds first seen since the last request, with their channel.
    fresh: Vec<(Id, Key)>,
}

impl Scans {
    /// Whether the embed still waits, and whether it is the first one of a new batch.
    fn wait(&mut self, channel: Id, key: Key) -> (bool, bool) {
        if let Some(over) = self.over.get(&key) {
            return (!over, false);
        }
        if self.over.len() >= KEPT {
            self.over.retain(|_, over| !*over);
        }
        self.over.insert(key.clone(), false);
        self.fresh.push((channel, key));
        (true, self.fresh.len() == 1)
    }

    fn finish(&mut self, batch: &[(Id, Key)]) {
        for (_, key) in batch {
            if let Some(over) = self.over.get_mut(key) {
                *over = true;
            }
        }
    }
}

thread_local! {
    static SCANS: RefCell<Scans> = RefCell::default();
}

/// `j1` and `jd` of module 135598: the messages of one channel, or of several.
fn request(batch: &[(Id, Key)]) -> Option<Request> {
    let mut messages: Vec<(Id, Id)> = Vec::new();
    for (channel, (message, ..)) in batch {
        if !messages.contains(&(*channel, *message)) {
            messages.push((*channel, *message));
        }
    }
    let channel = messages.first()?.0;
    let (route, body) = if messages.iter().all(|(other, _)| *other == channel) {
        let ids: Vec<String> = messages.iter().map(|(_, id)| id.to_string()).collect();
        (
            format!("/channels/{channel}/explicit-media"),
            serde_json::json!({ "message_ids": ids }),
        )
    } else {
        let list: Vec<_> = messages
            .iter()
            .map(|(channel, id)| {
                serde_json::json!({"channel_id": channel.to_string(), "message_id": id.to_string()})
            })
            .collect();
        (
            "/messages/explicit-media".to_owned(),
            serde_json::json!({ "messages": list }),
        )
    };
    Some(Request::Rest {
        key: None,
        method: reqwest::Method::PATCH,
        route,
        body: Some(body),
    })
}

impl Root {
    /// Whether an embed whose scan is missing is still covered. The first look at it asks for the scan.
    pub(super) fn embed_scan_waits(
        &self,
        message: &Message,
        index: usize,
        embed: &Embed,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = (message.id, index, embed.url.clone());
        let (waits, first) =
            SCANS.with(|scans| scans.borrow_mut().wait(message.channel_id, key));
        if first {
            // Everything this frame draws goes in one request.
            cx.spawn(async move |this, cx| {
                let batch = SCANS.with(|scans| std::mem::take(&mut scans.borrow_mut().fresh));
                let _ = this.update(cx, |this, _| {
                    if let Some(request) = request(&batch) {
                        let _ = this.requests.send(request);
                    }
                });
                cx.background_executor().timer(WAIT).await;
                SCANS.with(|scans| scans.borrow_mut().finish(&batch));
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
        waits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(message: Id, link: &str) -> Key {
        (message, 0, Some(link.to_owned()))
    }

    fn sent(batch: &[(Id, Key)]) -> (String, serde_json::Value) {
        let Some(Request::Rest {
            method,
            route,
            body,
            ..
        }) = request(batch)
        else {
            panic!("no request");
        };
        assert_eq!(method, reqwest::Method::PATCH);
        (route, body.unwrap())
    }

    #[test]
    fn an_embed_waits_once_and_a_new_link_waits_again() {
        let mut scans = Scans::default();
        assert_eq!(scans.wait(5, key(1, "a")), (true, true));
        assert_eq!(scans.wait(5, key(1, "a")), (true, false));
        assert_eq!(scans.wait(5, key(2, "a")), (true, false));
        let batch = std::mem::take(&mut scans.fresh);
        assert_eq!(batch.len(), 2);
        scans.finish(&batch);
        assert_eq!(scans.wait(5, key(1, "a")), (false, false));
        assert_eq!(scans.wait(5, key(1, "b")), (true, true));
    }

    #[test]
    fn one_channel_and_several_channels_use_their_own_routes() {
        assert!(request(&[]).is_none());
        let (route, body) = sent(&[(5, key(1, "a")), (5, key(1, "b")), (5, key(2, "a"))]);
        assert_eq!(route, "/channels/5/explicit-media");
        assert_eq!(body, serde_json::json!({"message_ids": ["1", "2"]}));
        let (route, body) = sent(&[(5, key(1, "a")), (6, key(2, "a"))]);
        assert_eq!(route, "/messages/explicit-media");
        assert_eq!(
            body["messages"][1],
            serde_json::json!({"channel_id": "6", "message_id": "2"})
        );
    }
}
