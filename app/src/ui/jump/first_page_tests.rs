//! A channel's first page on a whole `Root`: a load that ends with no page and no failure must not leave the channel on
//! the loading placeholders.
use super::FIRST_PAGE_WAIT;
use crate::net::{Request, RequestQueue, Update, request_channel};
use crate::ui::Root;
use dc_state::Id;
use gpui::{Entity, VisualTestContext};
use serde_json::json;
use std::time::Duration;

const ME: Id = 1;
const OTHER: Id = 14;
const DM: Id = 501;
pub(in crate::ui) const GUILD: Id = 100;
pub(in crate::ui) const CHAT: Id = 32;
/// A message of the DM a link points at.
const LINKED: Id = 900_000;

pub(in crate::ui) fn with_window(test: fn(&mut gpui::TestAppContext)) {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let mut cx = gpui::TestAppContext::single();
            test(&mut cx);
            cx.run_until_parked();
            cx.update(|cx| cx.quit());
            cx.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}

pub(in crate::ui) fn root(
    cx: &mut gpui::TestAppContext,
) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
    let (requests, queue) = request_channel();
    let (updates, _) = tokio::sync::mpsc::unbounded_channel();
    let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
    root.update(cx, |root, cx| {
        root.stores.dispatch("READY", &ready());
        cx.notify();
    });
    cx.run_until_parked();
    (root, queue, cx)
}

fn ready() -> serde_json::Value {
    json!({
        "user": {"id": ME.to_string(), "username": "me"},
        "guilds": [{
            "id": GUILD.to_string(),
            "properties": {"name": "fixture", "owner_id": ME.to_string()},
            "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "3072"}],
            "channels": [{"id": CHAT.to_string(), "type": 0, "name": "chat", "position": 0}],
        }],
        "private_channels": [{
            "id": DM.to_string(),
            "type": 1,
            "recipients": [{"id": OTHER.to_string(), "username": "other"}],
        }],
    })
}

fn drain(queue: &mut RequestQueue) -> Vec<Request> {
    std::iter::from_fn(|| queue.try_recv()).collect()
}

fn asked_newest(queue: &mut RequestQueue, channel: Id) -> bool {
    drain(queue).into_iter().any(
        |request| matches!(request, Request::LoadMessages { channel: asked } if asked == channel),
    )
}

/// The newest page of the DM, newest first as the route returns it.
fn page() -> serde_json::Value {
    json!(
        (0..50)
            .map(|i| json!({
                "id": (LINKED + 100 - i).to_string(), "channel_id": DM.to_string(),
                "author": {"id": OTHER.to_string(), "username": "other"},
                "timestamp": "2026-11-01T12:00:00Z", "type": 0, "content": "A row of history"
            }))
            .collect::<Vec<_>>()
    )
}

/// Opens the DM and, as a message link does, asks for the page around [`LINKED`] instead of the newest one.
fn open_dm_on_a_link(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        root.select_home(Some(DM));
        root.jump_to_message_id(DM, LINKED, true, None);
        cx.notify();
    });
    cx.run_until_parked();
}

pub(in crate::ui) fn passes(cx: &mut VisualTestContext, wait: Duration) {
    cx.executor().advance_clock(wait);
    cx.run_until_parked();
}

#[test]
fn the_retry_of_a_failed_jump_draws_the_newest_page() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_dm_on_a_link(&root, cx);
        root.update(cx, |root, cx| {
            root.update(Update::MessagesFailed { channel: DM }, cx);
            assert!(root.messages_load_error(cx).is_some());
            drain(&mut queue);
            // Try again (the automatic retries do the same) asks for the newest page.
            root.retry_load_messages(DM, cx);
        });
        assert!(asked_newest(&mut queue, DM));
        root.update(cx, |root, cx| {
            root.update(
                Update::Messages {
                    channel: DM,
                    page: page(),
                    started_ms: 0,
                },
                cx,
            );
            assert!(root.stores.window(DM).ready, "the page was set aside");
            assert!(!root.first_page_pending(DM));
        });
    });
}

#[test]
fn a_first_page_that_never_comes_ends_in_the_error_state() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.select_home(Some(DM));
            cx.notify();
        });
        cx.run_until_parked();
        passes(cx, FIRST_PAGE_WAIT / 2);
        root.update(cx, |root, cx| {
            assert!(root.first_page_pending(DM), "still waited for");
            assert!(root.messages_load_error(cx).is_none());
        });
        passes(cx, FIRST_PAGE_WAIT);
        root.update(cx, |root, cx| {
            assert!(!root.first_page_pending(DM));
            assert!(root.stores.window(DM).error);
            assert!(root.messages_load_error(cx).is_some(), "no Try again");
        });
    });
    // A page that came in time is left alone.
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.select_home(Some(DM));
            cx.notify();
            root.update(
                Update::Messages {
                    channel: DM,
                    page: page(),
                    started_ms: 0,
                },
                cx,
            );
        });
        passes(cx, FIRST_PAGE_WAIT * 2);
        root.update(cx, |root, _| {
            let window = root.stores.window(DM);
            assert!(window.ready && !window.error);
        });
    });
}

#[test]
fn reopening_a_channel_whose_first_page_is_overdue_asks_again() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        // The page around the link is on its way (`loadingMore`) when another channel is opened.
        open_dm_on_a_link(&root, cx);
        root.update(cx, |root, cx| {
            root.select(GUILD, Some(CHAT));
            cx.notify();
        });
        cx.run_until_parked();
        passes(cx, FIRST_PAGE_WAIT);
        drain(&mut queue);
        root.update(cx, |root, cx| {
            root.select_home(Some(DM));
            cx.notify();
        });
        assert!(asked_newest(&mut queue, DM));
    });
}

#[test]
fn a_late_failure_after_the_guard_fired_leaves_a_loaded_channel_alone() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.select_home(Some(DM));
            cx.notify();
        });
        cx.run_until_parked();
        passes(cx, FIRST_PAGE_WAIT);
        root.update(cx, |root, cx| {
            assert!(root.stores.window(DM).error);
            root.retry_load_messages(DM, cx);
            root.update(
                Update::Messages {
                    channel: DM,
                    page: page(),
                    started_ms: 0,
                },
                cx,
            );
            let window = root.stores.window(DM);
            assert!(window.ready && !window.loading_more && !window.error);
            // A late failure from the request the guard gave up on must not mark the loaded channel failed.
            root.update(Update::MessagesFailed { channel: DM }, cx);
            let window = root.stores.window(DM);
            assert!(window.ready && !window.error);
            assert!(root.messages_load_error(cx).is_none());
            // An edge load on a ready channel still records its failure when `loading_more` is set.
            root.stores.windows.entry(DM).or_default().loading_more = true;
            root.update(Update::MessagesFailed { channel: DM }, cx);
            let window = root.stores.window(DM);
            assert!(window.error && !window.loading_more);
        });
    });
}

/// READY again with the DM open: the DM's newest page is asked for again, unless it would be set aside.
fn ready_again(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        root.stores.dispatch("READY", &ready());
        root.reconcile_after_ready(None, Some(DM), None, cx);
    });
}

#[test]
fn a_ready_leaves_the_page_of_a_jump_on_its_way_alone() {
    // A newest page would cancel the page around the link, then be set aside as one that raced the jump.
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_dm_on_a_link(&root, cx);
        drain(&mut queue);
        ready_again(&root, cx);
        assert!(!asked_newest(&mut queue, DM));
    });
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.select_home(Some(DM));
            cx.notify();
        });
        cx.run_until_parked();
        drain(&mut queue);
        ready_again(&root, cx);
        assert!(asked_newest(&mut queue, DM));
    });
}

/// How long the DM's request waits out a 429 in [`open_rate_limited_dm`].
const RATE_LIMIT_WAIT: Duration = Duration::from_secs(45);

/// Opens the DM, whose request is answered 429 and waits [`RATE_LIMIT_WAIT`] before it asks again, past the watch of
/// its ask. `hovered`: the wait was told before the open, which waits for that request.
fn open_rate_limited_dm(
    cx: &mut gpui::TestAppContext,
    hovered: bool,
) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
    let (root, queue, cx) = root(cx);
    if hovered {
        tell_rate_limit(&root, cx);
    }
    root.update(cx, |root, cx| {
        root.select_home(Some(DM));
        cx.notify();
    });
    cx.run_until_parked();
    if !hovered {
        tell_rate_limit(&root, cx);
    }
    passes(cx, FIRST_PAGE_WAIT);
    root.update(cx, |root, cx| {
        assert!(root.first_page_pending(DM), "the skeleton stays");
        assert!(root.messages_load_error(cx).is_none());
    });
    (root, queue, cx)
}

fn tell_rate_limit(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        let wait = RATE_LIMIT_WAIT;
        root.update(Update::MessagesRateLimited { channel: DM, wait }, cx);
    });
}

#[test]
fn a_first_page_waiting_out_a_rate_limit_keeps_the_skeleton_until_it_asks_again() {
    with_window(|cx| {
        let (root, _queue, cx) = open_rate_limited_dm(cx, false);
        // Still nothing 20 seconds after it asked again.
        passes(cx, RATE_LIMIT_WAIT);
        root.update(cx, |root, cx| {
            assert!(root.stores.window(DM).error);
            assert!(root.messages_load_error(cx).is_some(), "no Try again");
        });
    });
    // A hover's request was answered 429 before the open, which then waits for it.
    with_window(|cx| {
        let (root, _queue, cx) = open_rate_limited_dm(cx, true);
        passes(cx, RATE_LIMIT_WAIT);
        root.update(cx, |root, cx| {
            assert!(root.messages_load_error(cx).is_some(), "no Try again");
        });
    });
    // The page that comes when the wait ends is drawn, and the watch leaves it.
    with_window(|cx| {
        let (root, _queue, cx) = open_rate_limited_dm(cx, false);
        root.update(cx, |root, cx| {
            root.update(
                Update::Messages {
                    channel: DM,
                    page: page(),
                    started_ms: 0,
                },
                cx,
            );
        });
        passes(cx, RATE_LIMIT_WAIT);
        root.update(cx, |root, _| {
            let window = root.stores.window(DM);
            assert!(window.ready && !window.error);
        });
    });
}

/// The DM is on its first load, then the load fails when its watch runs out.
fn the_first_page_is_watched(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        assert!(root.first_page_pending(DM), "no skeleton");
        assert!(root.messages_load_error(cx).is_none());
    });
    passes(cx, FIRST_PAGE_WAIT);
    root.update(cx, |root, cx| {
        assert!(root.stores.window(DM).error);
        assert!(root.messages_load_error(cx).is_some(), "no Try again");
    });
}

#[test]
fn a_jump_into_a_channel_whose_page_failed_loads_as_a_first_page() {
    // A link from another channel.
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.select_home(Some(DM));
            root.update(Update::MessagesFailed { channel: DM }, cx);
            root.select(GUILD, Some(CHAT));
            root.jump_to_message_id(DM, LINKED, true, None);
            cx.notify();
        });
        cx.run_until_parked();
        the_first_page_is_watched(&root, cx);
    });
    // A jump in the open channel.
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.select_home(Some(DM));
            root.update(Update::MessagesFailed { channel: DM }, cx);
            root.jump_to_message_id(DM, LINKED, true, None);
            cx.notify();
        });
        cx.run_until_parked();
        the_first_page_is_watched(&root, cx);
    });
}
