//! A root with an account, two friends, a group and a server, for the plugins' tests.

use super::super::Root;
use crate::plugins;
use gpui::{AppContext as _, Context, TestAppContext};
use serde_json::json;

/// The account of [`run`].
pub(super) const ME: u64 = 10;

/// Runs `body` with `plugin` on, for this test alone, on a thread with the stack the root needs.
pub(super) fn run(
    plugin: &'static str,
    body: impl FnOnce(&mut Root, &mut Context<Root>) + Send + 'static,
) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            let (requests, _queue) = crate::net::request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let root = app.new(|cx| Root::new(requests, updates, cx));
            root.update(&mut app, |root, cx| {
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "session_id": "s1",
                        "user": {"id": ME.to_string(), "username": "me", "discriminator": "0"},
                        "users": [
                            {"id": "20", "username": "ivy", "global_name": "Ivy", "discriminator": "0"},
                            {"id": "21", "username": "ben", "discriminator": "0"}
                        ],
                        "relationships": [{"id": "20", "type": 1}, {"id": "21", "type": 1}],
                        "private_channels": [
                            {"id": "30", "type": 1, "recipient_ids": ["20"]},
                            {"id": "31", "type": 1, "recipient_ids": ["21"]},
                            {"id": "32", "type": 3, "name": "group", "recipient_ids": ["20", "21"]}
                        ],
                        "guilds": [{
                            "id": "40", "name": "Guild", "owner_id": ME.to_string(),
                            "channels": [
                                {"id": "41", "type": 0, "name": "general", "position": 0},
                                {"id": "42", "type": 2, "name": "voice", "position": 1},
                                {"id": "43", "type": 2, "name": "music", "position": 2}
                            ],
                            "roles": [
                                {"id": "40", "name": "@everyone", "position": 0, "permissions": "0"}
                            ],
                            "members": [{"user": {"id": "10", "username": "me"}, "roles": []}]
                        }]
                    }),
                );
                plugins::update_on_this_thread(|state| {
                    state.master = true;
                    state.set_enabled(plugin, true);
                });
                body(root, cx);
            });
        })
        .unwrap()
        .join()
        .unwrap();
}
