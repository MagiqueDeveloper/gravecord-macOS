//! A window of the app for the tests that count what is drawn again: how often each region and the main view were
//! asked for another frame.

use super::{Root, regions};
use crate::net::request_channel;
use gpui::{Entity, Subscription, TestAppContext, VisualTestContext, px, size};
use serde_json::{Value, json};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

/// The server the window shows.
pub(super) const GUILD: dc_state::Id = 10;

/// How often each region was asked to draw again, and the main view alone, since the last look.
pub(super) struct Watch {
    counts: Rc<[Cell<u32>; regions::KINDS + 1]>,
    _watching: Vec<Subscription>,
}

impl Watch {
    pub(super) fn new(root: &Entity<Root>, cx: &mut VisualTestContext) -> Self {
        let (counts, _watching) = root.update(cx, |root, cx| root.regions.watch_for_tests(cx));
        Self { counts, _watching }
    }

    pub(super) fn take(&self) -> Vec<u32> {
        self.counts.iter().map(Cell::take).collect()
    }

    /// The main view was asked to draw again since the last look, and none of the regions.
    pub(super) fn main_alone(&self, what: &str) {
        let asked = self.take();
        assert!(asked[regions::KINDS] > 0, "{what}: the main view: {asked:?}");
        self.none_of(&asked, &[], what);
    }

    /// The region `kind` was asked to draw again since the last look, and none of the others.
    pub(super) fn region_alone(&self, kind: regions::Kind, what: &str) {
        let asked = self.take();
        assert!(asked[kind as usize] > 0, "{what}: the region: {asked:?}");
        self.none_of(&asked, &[kind], what);
    }

    /// Nothing was asked to draw again since the last look.
    pub(super) fn nothing(&self, what: &str) {
        assert_eq!(self.take(), [0; regions::KINDS + 1], "{what}");
    }

    fn none_of(&self, asked: &[u32], but: &[regions::Kind], what: &str) {
        for (index, name) in regions::NAMES.iter().enumerate() {
            if !but.iter().any(|kind| *kind as usize == index) {
                assert_eq!(asked[index], 0, "{what}: {name}");
            }
        }
    }
}

/// Runs `test` in a window of 1280 by 720 that shows the first text channel of a server's `channels`.
pub(super) fn in_a_guild(
    channels: Value,
    test: impl FnOnce(&Entity<Root>, &mut VisualTestContext, &Watch) + Send + 'static,
) {
    let run = move || {
        let mut app = TestAppContext::single();
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
        cx.simulate_resize(size(px(1280.), px(720.)));
        let allowed = dc_state::permissions::VIEW_CHANNEL | dc_state::permissions::CONNECT;
        let first = channels
            .as_array()
            .into_iter()
            .flatten()
            .find(|channel| channel["type"] == 0)
            .and_then(|channel| channel["id"].as_str()?.parse().ok());
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": GUILD.to_string(),
                        "properties": {"name": "server", "owner_id": "2"},
                        "roles": [{
                            "id": GUILD.to_string(), "name": "@everyone",
                            "permissions": allowed.to_string(),
                        }],
                        "channels": channels,
                    }],
                    "private_channels": [],
                }),
            );
            root.ready = true;
            root.select(GUILD, first);
            cx.notify();
        });
        settle(cx);
        let watch = Watch::new(&root, cx);
        test(&root, cx, &watch);
    };
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap();
}

/// One text channel.
pub(super) fn one_channel() -> Value {
    json!([{"id": "20", "type": 0, "name": "general", "position": 0}])
}

/// One frame, `wait` later on both clocks: styles move with the real one, the timers with the test's.
pub(super) fn frame(cx: &mut VisualTestContext, wait: u64) {
    let wait = Duration::from_millis(wait);
    std::thread::sleep(wait);
    super::motion::pass(wait);
    cx.executor().advance_clock(wait);
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
}

/// Frames until everything that moves on its own at the start is over.
pub(super) fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        frame(cx, 300);
    }
}
