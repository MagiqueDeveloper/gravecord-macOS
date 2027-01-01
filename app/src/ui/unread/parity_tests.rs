//! Unread state, the NEW line and sends against the official read state store (module 218461) and message list
//! (modules 891522, 755364), on a whole `Root`.
use crate::net::{Request, RequestQueue, Update, request_channel};
use crate::ui::{Root, Row};
use crate::ui::thread_side::{SideKind, list_at_bottom};
use dc_state::Id;
use gpui::{Entity, VisualTestContext};
use serde_json::json;

const ME: Id = 1;
const OTHER: Id = 14;
const DM: Id = 501;
const GUILD: Id = 100;
const CHAT: Id = 32;
const THREAD: Id = 700;
/// The newest message of a loaded page.
const LAST: Id = 1_000_000;

fn root(cx: &mut gpui::TestAppContext) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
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

/// The READY of the fixture: the account, one server with one text channel, and the DM.
fn ready() -> serde_json::Value {
    json!({
        "user": {"id": ME.to_string(), "username": "me"},
        "guilds": [{
            "id": GUILD.to_string(),
            "properties": {"name": "fixture", "owner_id": ME.to_string()},
            "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "3072"}],
            "channels": [
                {"id": CHAT.to_string(), "type": 0, "name": "chat", "position": 0},
            ],
        }],
        "private_channels": [{
            "id": DM.to_string(),
            "type": 1,
            "recipients": [{"id": OTHER.to_string(), "username": "other"}],
        }],
    })
}

fn with_window(test: fn(&mut gpui::TestAppContext)) {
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

fn message(id: Id, channel: Id, author: Id) -> serde_json::Value {
    json!({
        "id": id.to_string(), "channel_id": channel.to_string(),
        "author": {"id": author.to_string(), "username": if author == ME { "me" } else { "other" }},
        "timestamp": "2026-11-01T12:00:00Z", "type": 0, "content": "A row of history"
    })
}

/// `count` messages of `channel` ending at `LAST`, newest first as the route returns them.
fn page(channel: Id, count: Id) -> serde_json::Value {
    page_to(channel, LAST, count)
}

/// `count` messages of `channel` ending at `newest`, newest first.
fn page_to(channel: Id, newest: Id, count: Id) -> serde_json::Value {
    json!(
        (0..count)
            .map(|i| message(newest - i, channel, OTHER))
            .collect::<Vec<_>>()
    )
}

fn drain(queue: &mut RequestQueue) -> Vec<Request> {
    std::iter::from_fn(|| queue.try_recv()).collect()
}

/// The messages `channel` was acked at by the requests queued since the last drain.
fn acks(queue: &mut RequestQueue, channel: Id) -> Vec<Id> {
    drain(queue)
        .into_iter()
        .filter_map(|request| match request {
            Request::Ack {
                channel: acked,
                message,
                ..
            } if acked == channel => Some(message),
            _ => None,
        })
        .collect()
}

/// The newest page of `channel` arriving for a `LoadMessages`.
fn newest_page(root: &mut Root, channel: Id, newest: Id, cx: &mut gpui::Context<Root>) {
    root.update(
        Update::Messages {
            channel,
            page: page_to(channel, newest, 50),
            started_ms: 0,
        },
        cx,
    );
}

/// Scrolls the chat up to `row` and lets it lay out there.
fn scroll_up(root: &Entity<Root>, cx: &mut VisualTestContext, row: usize) {
    root.update(cx, |root, cx| {
        root.list.scroll_to(gpui::ListOffset {
            item_ix: row,
            offset_in_item: gpui::px(0.),
        });
        cx.notify();
    });
    run_frames(cx);
}

/// Scrolls the chat up so the row of the open channel's message `id` starts the view: the leading skeleton rows
/// vary in number, so a row index alone may land among them.
fn scroll_up_to_message(root: &Entity<Root>, cx: &mut VisualTestContext, id: Id) {
    let row = root.update(cx, |root, _| {
        let messages = &root.stores.messages[&root.channel.unwrap()];
        root.rows
            .iter()
            .position(|row| matches!(row, Row::Message { index, .. } if messages[*index].id == id))
            .unwrap()
    });
    scroll_up(root, cx, row);
}

/// Runs rendered frames and any `request_animation_frame` callbacks they schedule (bounded so unrelated
/// animations cannot spin).
fn run_frames(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    for _ in 0..8 {
        let ran = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        if ran == 0 {
            break;
        }
    }
}

/// The open DM with a page loaded and the view at its bottom.
fn open_dm(root: &Entity<Root>, cx: &mut VisualTestContext) {
    cx.update(|window, _| window.activate_window());
    root.update(cx, |root, cx| {
        root.stores.load_messages(DM, &page(DM, 50));
        root.stores.read_states.ack_local(DM, LAST, false);
        root.notification_focused = true;
        root.select_home(Some(DM));
        root.list.scroll_to_end();
        cx.notify();
    });
    cx.run_until_parked();
}

#[test]
fn a_failed_page_with_messages_loaded_shows_the_error_bar_and_its_retry() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_dm(&root, cx);
        // A jump to the present failed: the window is still cut off from the newest message.
        root.update(cx, |root, cx| {
            let window = root.stores.windows.get_mut(&DM).unwrap();
            window.has_more_after = true;
            window.loading_more = true;
            window.ready = false;
            root.update(Update::MessagesFailed { channel: DM }, cx);
            assert!(root.messages_error_bar(cx).is_some());
            assert!(root.jump_to_present_bar(cx).is_none());
            drain(&mut queue);
            root.reload_failed_window(DM, cx);
            // The reload runs with the bar still up, its button swapped for the ellipsis (`loading: o.loadingMore`).
            assert!(root.messages_error_bar(cx).is_some());
        });
        let present = drain(&mut queue).into_iter().any(|request| {
            matches!(request, Request::FetchMessages { spec }
                if spec.channel == DM && spec.jump.as_ref().is_some_and(|jump| jump.present))
        });
        assert!(present);
    });
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_dm(&root, cx);
        // A page of older messages failed in a window that holds the newest one.
        root.update(cx, |root, cx| {
            root.stores.windows.get_mut(&DM).unwrap().loading_more = true;
            root.update(Update::MessagesFailed { channel: DM }, cx);
            assert!(root.messages_error_bar(cx).is_some());
            drain(&mut queue);
            root.reload_failed_window(DM, cx);
        });
        let reload = drain(&mut queue).into_iter().any(|request| {
            matches!(request, Request::FetchMessages { spec }
                if spec.channel == DM && spec.truncate && spec.jump.is_none()
                    && spec.before.is_none() && spec.after.is_none())
        });
        assert!(reload);
    });
}

/// The DM open in the chat and `THREAD` beside it with `count` messages, read, its view built.
fn open_thread_side(root: &Entity<Root>, cx: &mut VisualTestContext, count: Id) {
    open_dm(root, cx);
    root.update(cx, |root, cx| {
        root.stores.load_messages(THREAD, &page(THREAD, count));
        root.stores.read_states.ack_local(THREAD, LAST, false);
        root.open_thread_side(THREAD, cx);
        root.refresh_side_view(SideKind::Thread);
    });
    cx.run_until_parked();
}

/// Where the NEW line of the thread beside the chat stands: the message after it.
fn side_line(root: &Root) -> Option<Id> {
    let rows = &root.side_view(SideKind::Thread).unwrap().rows;
    let line = rows
        .iter()
        .position(|row| matches!(row, Row::NewDivider { .. }))?;
    match rows.get(line + 1) {
        Some(Row::Message { index, .. }) => Some(root.stores.messages[&THREAD][*index].id),
        _ => None,
    }
}

#[test]
fn a_thread_opened_with_unread_messages_shows_the_new_line_until_a_local_ack() {
    fn opened(cx: &mut gpui::TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
        let (root, _queue, cx) = root(cx);
        open_dm(&root, cx);
        root.update(cx, |root, cx| {
            root.stores.load_messages(THREAD, &page(THREAD, 30));
            root.stores.read_states.ack_local(THREAD, LAST - 5, false);
            root.open_thread_side(THREAD, cx);
            root.refresh_side_view(SideKind::Thread);
        });
        run_frames(cx);
        (root, cx)
    }
    with_window(|cx| {
        let (root, cx) = opened(cx);
        root.update(cx, |root, _| {
            assert_eq!(side_line(root), Some(LAST - 4));
            assert_eq!(root.divider_after(), None, "the chat's own line");
            // Reading the thread keeps the line; the account's own message takes it.
            root.stores.read_states.ack_local(THREAD, LAST, false);
            root.refresh_side_view(SideKind::Thread);
            assert_eq!(side_line(root), Some(LAST - 4));
            root.start_local_send(THREAD, "hello".into(), Vec::new(), None, Vec::new());
            root.refresh_side_view(SideKind::Thread);
            assert_eq!(side_line(root), None);
        });
    });
    with_window(|cx| {
        let (root, cx) = opened(cx);
        root.update_in(cx, |root, window, cx| {
            assert!(root.escape_chain(window, cx));
            root.refresh_side_view(SideKind::Thread);
            assert_eq!(side_line(root), None);
        });
    });
}

#[test]
fn a_threads_first_message_does_not_show_its_own_thread() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, _| {
            let mut data = message(THREAD, CHAT, OTHER);
            data["flags"] = json!(32);
            data["thread"] = json!({
                "id": THREAD.to_string(), "parent_id": CHAT.to_string(), "type": 11, "name": "plans",
            });
            let first = dc_state::Message::from_value(&data).unwrap();
            root.channel = Some(CHAT);
            assert!(root.thread_spine(&first).is_some());
            root.channel = Some(THREAD);
            assert!(root.thread_spine(&first).is_none());
        });
    });
}

#[test]
fn a_thread_kept_at_its_bottom_beside_the_chat_keeps_taking_messages() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open_thread_side(&root, cx, 120);
        root.update(cx, |root, cx| {
            root.update(
                Update::Dispatch {
                    name: "MESSAGE_CREATE".into(),
                    data: message(LAST + 1, THREAD, OTHER),
                },
                cx,
            );
            let window = &root.stores.windows[&THREAD];
            assert!(window.at_bottom);
            assert!(!window.has_more_after);
            assert_eq!(root.stores.messages[&THREAD].last().unwrap().id, LAST + 1);
        });
    });
}

#[test]
fn a_send_from_the_thread_beside_the_chat_scrolls_that_view_to_the_message() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open_thread_side(&root, cx, 30);
        root.update(cx, |root, _| {
            let side = root.side_view(SideKind::Thread).unwrap();
            side.list.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.),
            });
            assert!(!list_at_bottom(&side.list));
            root.start_local_send(THREAD, "hello".into(), Vec::new(), None, Vec::new());
            let side = root.side_view(SideKind::Thread).unwrap();
            assert!(list_at_bottom(&side.list));
            assert!(root.stores.windows[&THREAD].at_bottom);
        });
    });
}

fn dispatch(root: &mut Root, name: &str, data: serde_json::Value, cx: &mut gpui::Context<Root>) {
    root.update(
        Update::Dispatch {
            name: name.into(),
            data,
        },
        cx,
    );
}

/// The DM open, read to `LAST`, with the view at its bottom.
fn read_dm(root: &Entity<Root>, cx: &mut VisualTestContext) {
    open_dm(root, cx);
    root.update(cx, |root, _| {
        assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
        assert!(root.is_at_bottom());
        // Start without a NEW line, whatever opening the DM left.
        root.unread_from = None;
    });
}

#[test]
fn an_idle_account_leaves_an_arriving_message_unread_until_it_is_back() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            root.go_idle_for_test(1);
            dispatch(root, "MESSAGE_CREATE", message(LAST + 1, DM, OTHER), cx);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(root.keys.pending_live_read, Some((ME, DM)));
            assert_eq!(root.divider_after(), Some(LAST));
            // A window focus ends idle (module 885576 `O` dispatches `IDLE` after `WINDOW_FOCUS`), but the read
            // state store still sees the account idle while it handles that focus, and has no `IDLE` handler.
            root.notification_focus_changed(true, cx);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
        });
        // The next trigger reads it: the list moving (`UPDATE_CHANNEL_DIMENSIONS`) back to its bottom.
        scroll_up(&root, cx, 30);
        root.update(cx, |root, cx| {
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            root.list.scroll_to_end();
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST + 1);
            assert_eq!(root.divider_after(), Some(LAST));
        });
    });
}

#[test]
fn mark_unread_sends_the_mention_count_of_the_messages_after_it() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        drain(&mut queue);
        root.update(cx, |root, _| {
            root.mark_unread(DM, LAST - 4);
            assert_eq!(root.stores.read_states.states[&DM].mention_count, 5);
        });
        let sent = drain(&mut queue).into_iter().find_map(|request| match request {
            Request::Ack {
                channel: DM,
                message,
                manual: true,
                mention_count,
                ..
            } => Some((message, mention_count)),
            _ => None,
        });
        assert_eq!(sent, Some((LAST - 5, 5)));
    });
}

#[test]
fn escape_reads_a_channel_held_by_mark_unread_and_takes_the_line_away() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, _| root.mark_unread(DM, LAST - 4));
        root.update_in(cx, |root, window, cx| {
            assert!(root.escape_chain(window, cx));
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert!(!root.stores.read_states.states[&DM].manual);
            assert_eq!(root.divider_after(), None);
        });
    });
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        // A read channel that still shows its line.
        root.update_in(cx, |root, window, cx| {
            root.unread_from = Some((DM, LAST - 3));
            root.escape_chain(window, cx);
            assert_eq!(root.divider_after(), None);
        });
    });
}

#[test]
fn an_own_message_takes_the_new_line_away() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            root.unread_from = Some((DM, LAST - 3));
            dispatch(root, "MESSAGE_CREATE", message(LAST + 1, DM, ME), cx);
            assert_eq!(root.divider_after(), None);
            // The optimistic row of a send does the same.
            root.unread_from = Some((DM, LAST - 3));
            root.start_local_send(DM, "hello".into(), Vec::new(), None, Vec::new());
            assert_eq!(root.divider_after(), None);
        });
    });
}

#[test]
fn a_jump_inside_the_newest_page_keeps_the_channel_unread_until_the_bottom() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        drain(&mut queue);
        root.update(cx, |root, cx| {
            root.stores.read_states.ack_local(DM, LAST - 40, false);
            root.jump_to_message_id(DM, LAST - 35, true, None);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST - 40);
            assert_eq!(root.keys.pending_live_read, Some((ME, DM)));
            assert_eq!(root.divider_after(), Some(LAST - 40));
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            assert!(!root.jump_pending());
            assert!(!root.is_at_bottom());
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST - 40);
            assert_eq!(root.keys.pending_live_read, Some((ME, DM)));
            assert_eq!(root.divider_after(), Some(LAST - 40));
            assert_eq!(
                drain(&mut queue)
                    .into_iter()
                    .filter(|r| matches!(r, Request::Ack { channel: DM, .. }))
                    .count(),
                0
            );
            root.list.scroll_to_end();
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(root.is_at_bottom());
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(
                drain(&mut queue)
                    .into_iter()
                    .filter(|r| matches!(r, Request::Ack { channel: DM, message: LAST, .. }))
                    .count(),
                1
            );
        });
    });
}

#[test]
fn selecting_the_open_channel_again_keeps_mark_unread_and_the_line() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, _| {
            root.mark_unread(DM, LAST - 4);
            root.select_home(Some(DM));
            assert!(root.stores.read_states.states[&DM].manual);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST - 5);
            assert_eq!(root.divider_after(), Some(LAST - 5));
        });
    });
}

fn ack(message: Id, manual: Option<bool>) -> serde_json::Value {
    let mut data = json!({"channel_id": DM.to_string(), "message_id": message.to_string()});
    if let Some(manual) = manual {
        data["manual"] = json!(manual);
    }
    data
}

#[test]
fn an_ack_from_another_session_moves_or_takes_the_line() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            root.unread_from = Some((DM, LAST - 5));
            // This session's own ack coming back changes nothing.
            dispatch(root, "MESSAGE_ACK", ack(LAST, None), cx);
            assert_eq!(root.divider_after(), Some(LAST - 5));
            // Mark Unread on another device.
            dispatch(root, "MESSAGE_ACK", ack(LAST - 2, Some(true)), cx);
            assert_eq!(root.divider_after(), Some(LAST - 2));
            // Read there.
            dispatch(root, "MESSAGE_ACK", ack(LAST, Some(false)), cx);
            assert_eq!(root.divider_after(), None);
        });
    });
}

#[test]
fn mark_as_read_keeps_the_line_and_a_blur_only_makes_it_stale() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            root.mark_unread(DM, LAST - 4);
            root.mark_current_read(cx);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(root.divider_after(), Some(LAST - 5));
            root.notification_focus_changed(false, cx);
            assert_eq!(root.divider_after(), Some(LAST - 5));
            // The next message while the window is in the background moves the stale line to it.
            dispatch(root, "MESSAGE_CREATE", message(LAST + 1, DM, OTHER), cx);
            assert_eq!(root.divider_after(), Some(LAST));
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
        });
    });
}

#[test]
fn the_new_line_inside_a_group_keeps_the_group_together() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, _| {
            root.unread_from = Some((DM, LAST - 3));
            root.rebuild_rows();
            let at = root
                .rows
                .iter()
                .position(|row| matches!(row, Row::NewDivider { .. }))
                .unwrap();
            assert!(matches!(root.rows[at], Row::NewDivider { mid_group: true }));
            assert!(matches!(root.rows[at + 1], Row::Message { head: false, .. }));
        });
    });
}

#[test]
fn the_bar_counts_from_the_current_ack_and_keeps_the_line_s_time() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, _| {
            // The line from before the last read, then one new message.
            root.unread_from = Some((DM, LAST - 10));
            root.stores.read_states.ack_local(DM, LAST - 1, false);
            let bar = root.new_messages_bar_content(DM).unwrap();
            assert!(bar.label.starts_with("1 new message since"), "{}", bar.label);
            assert_eq!(bar.first_id, LAST);
        });
    });
}

#[test]
fn a_first_unread_message_in_a_blocked_fold_puts_the_line_above_the_fold() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        const BLOCKED: Id = 77;
        read_dm(&root, cx);
        root.update(cx, |root, _| {
            root.stores.relationships.insert(BLOCKED, 2);
            if let Some(list) = root.stores.messages.get_mut(&DM)
                && let Some(message) = list.iter_mut().find(|message| message.id == LAST - 3)
            {
                message.author.id = BLOCKED;
            }
            root.unread_from = Some((DM, LAST - 4));
            root.rebuild_rows();
            let fold = root
                .rows
                .iter()
                .position(|row| matches!(row, Row::Blocked { first, .. } if *first == LAST - 3))
                .unwrap();
            assert!(matches!(root.rows[fold - 1], Row::NewDivider { .. }));
            assert_eq!(
                root.rows
                    .iter()
                    .filter(|row| matches!(row, Row::NewDivider { .. }))
                    .count(),
                1
            );
        });
    });
}

#[test]
fn a_delete_takes_a_read_channel_s_lingering_line_away() {
    with_window(|cx| {
        // The departure animation holds the delete only with motion on, whatever the system's setting.
        crate::ui::motion::force_reduced(Some(false));
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            root.unread_from = Some((DM, LAST - 3));
            dispatch(
                root,
                "MESSAGE_DELETE_BULK",
                json!({"ids": [(LAST - 20).to_string()], "channel_id": DM.to_string()}),
                cx,
            );
            assert_eq!(root.divider_after(), None);
            // A single delete of a loaded row waits for its departure animation and applies when that ends.
            root.unread_from = Some((DM, LAST - 3));
            dispatch(
                root,
                "MESSAGE_DELETE",
                json!({"id": (LAST - 21).to_string(), "channel_id": DM.to_string()}),
                cx,
            );
            assert_eq!(root.divider_after(), Some(LAST - 3));
            root.release_message_delete(LAST - 21, cx);
            assert_eq!(root.divider_after(), None);
        });
    });
}

#[test]
fn a_page_holding_the_newest_message_takes_a_read_channel_s_line_away() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            root.unread_from = Some((DM, LAST - 3));
            root.update(
                Update::Messages {
                    channel: DM,
                    page: page(DM, 50),
                    started_ms: 0,
                },
                cx,
            );
            assert_eq!(root.divider_after(), None);
            root.unread_from = Some((DM, LAST - 3));
            let spec = dc_state::message_window::FetchSpec {
                channel: DM,
                limit: 50,
                jump: Some(dc_state::message_window::Jump::to_present()),
                ..Default::default()
            };
            root.update(
                Update::MessagesLoaded {
                    spec,
                    page: page(DM, 50),
                },
                cx,
            );
            assert_eq!(root.divider_after(), None);
        });
    });
}

#[test]
fn mark_server_read_keeps_the_line_of_an_open_channel_that_was_read() {
    const OTHER_CHAT: Id = 33;
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "CHANNEL_CREATE",
                &json!({"id": OTHER_CHAT.to_string(), "guild_id": GUILD.to_string(), "type": 0, "name": "other", "position": 1}),
            );
            root.stores.dispatch("MESSAGE_CREATE", &{
                let mut arrived = message(LAST + 7, OTHER_CHAT, OTHER);
                arrived["guild_id"] = json!(GUILD.to_string());
                arrived
            });
            root.stores.load_messages(CHAT, &page(CHAT, 50));
            root.stores.read_states.ack_local(CHAT, LAST, false);
            root.notification_focused = true;
            root.select(GUILD, Some(CHAT));
            root.unread_from = Some((CHAT, LAST - 3));
            assert!(root.stores.is_unread(OTHER_CHAT));
            root.mark_server_read(cx);
            assert_eq!(root.stores.read_states.acked(OTHER_CHAT, 0), LAST + 7);
            assert_eq!(root.divider_after(), Some(LAST - 3));
        });
    });
}

#[test]
fn the_jump_bar_stays_with_an_ellipsis_while_the_present_loads() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            let window = root.stores.windows.get_mut(&DM).unwrap();
            window.has_more_after = true;
            window.ready = false;
            window.loading_more = true;
            window.jumped_to_present = true;
            assert!(root.jump_to_present_bar(cx).is_some());
        });
    });
}

#[test]
fn mark_as_read_from_the_channel_menu_keeps_the_line() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, _| {
            root.stores.read_states.ack_local(DM, LAST - 5, false);
            root.mark_channel_read(DM);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(root.divider_after(), Some(LAST - 5));
        });
    });
}

#[test]
fn opening_an_unread_channel_lands_on_the_line_and_stays_unread() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            root.select(GUILD, Some(CHAT));
            root.stores.read_states.ack_local(DM, LAST - 40, false);
            drain(&mut queue);
            root.select_home(Some(DM));
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST - 40);
            assert_eq!(root.divider_after(), Some(LAST - 40));
            assert_eq!(root.keys.pending_live_read, Some((ME, DM)));
            assert!(root.jump_pending());
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            assert!(!root.jump_pending());
            assert!(!root.is_at_bottom());
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST - 40);
            assert_eq!(root.divider_after(), Some(LAST - 40));
            assert_eq!(root.keys.pending_live_read, Some((ME, DM)));
            assert_eq!(
                drain(&mut queue)
                    .into_iter()
                    .filter(|r| matches!(r, Request::Ack { channel: DM, .. }))
                    .count(),
                0
            );
            root.list.scroll_to_end();
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(root.is_at_bottom());
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(
                drain(&mut queue)
                    .into_iter()
                    .filter(|r| matches!(r, Request::Ack { channel: DM, message: LAST, .. }))
                    .count(),
                1
            );
        });
    });
    // Messages that all fit the view leave it at its bottom: the channel is read once it has landed.
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            root.stores.load_messages(DM, &page(DM, 3));
            root.stores.read_states.ack_local(DM, LAST - 2, false);
            root.notification_focused = true;
            drain(&mut queue);
            root.select_home(Some(DM));
            assert!(root.jump_pending());
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(!root.jump_pending());
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(root.divider_after(), Some(LAST - 2));
            assert_eq!(
                drain(&mut queue)
                    .into_iter()
                    .filter(|r| matches!(r, Request::Ack { channel: DM, message: LAST, .. }))
                    .count(),
                1
            );
        });
    });
}

#[test]
fn a_reconnect_reload_keeps_a_view_at_the_bottom_there_and_reads_it() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            crate::ui::last_channel::start_recording();
            dispatch(root, "READY", ready(), cx);
            assert!(!root.stores.window(DM).ready);
            drain(&mut queue);
            newest_page(root, DM, LAST + 1, cx);
            // Module 730276 `restoreScroll` runs once per mounted list: a reload does not land on the NEW line.
            assert!(!root.jump_pending());
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(root.is_at_bottom());
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST + 1);
            assert_eq!(acks(&mut queue, DM), vec![LAST + 1]);
        });
    });
}

#[test]
fn a_reconnect_reload_keeps_a_scrolled_up_view_where_it_is_and_unread() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        scroll_up_to_message(&root, cx, LAST - 45);
        root.update(cx, |root, cx| {
            let place = root.scroll_anchor().map(|(message, _)| message);
            assert_eq!(place, Some(LAST - 45));
            crate::ui::last_channel::start_recording();
            dispatch(root, "READY", ready(), cx);
            assert_eq!(root.scroll_anchor().map(|(message, _)| message), place);
            drain(&mut queue);
            // The reloaded page reaches past the oldest message the view could start at.
            root.update(
                Update::Messages {
                    channel: DM,
                    page: page_to(DM, LAST + 1, 60),
                    started_ms: 0,
                },
                cx,
            );
            assert!(!root.jump_pending());
            assert_eq!(root.scroll_anchor().map(|(message, _)| message), place);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(root.keys.pending_live_read, Some((ME, DM)));
            assert_eq!(root.divider_after(), Some(LAST));
            assert_eq!(acks(&mut queue, DM), Vec::<Id>::new());
            // Unfocused and focused again: still above the bottom, so still unread (module 218461 `eP`).
            root.notification_focus_changed(false, cx);
            root.notification_focus_changed(true, cx);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(acks(&mut queue, DM), Vec::<Id>::new());
        });
    });
}

#[test]
fn a_page_landing_with_the_view_scrolled_up_keeps_the_channel_unread() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        scroll_up(&root, cx, 30);
        root.update(cx, |root, cx| {
            drain(&mut queue);
            newest_page(root, DM, LAST + 1, cx);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(root.keys.pending_live_read, Some((ME, DM)));
            assert_eq!(root.divider_after(), Some(LAST));
            assert_eq!(acks(&mut queue, DM), Vec::<Id>::new());
        });
    });
}

#[test]
fn a_fresh_page_arriving_during_the_landing_is_loaded_and_the_landing_goes_on() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            root.stores.read_states.ack_local(DM, LAST - 40, false);
            root.notification_focused = true;
            root.select_home(Some(DM));
            // The page kept from before (`DeliverThenFetch`), then the server's answer with a newer message.
            newest_page(root, DM, LAST, cx);
            assert!(root.jump_pending());
            newest_page(root, DM, LAST + 1, cx);
            assert_eq!(root.stores.messages[&DM].last().unwrap().id, LAST + 1);
            assert!(root.jump_pending());
            drain(&mut queue);
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(!root.jump_pending());
            assert!(!root.is_at_bottom());
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST - 40);
            assert_eq!(root.divider_after(), Some(LAST - 40));
            assert_eq!(acks(&mut queue, DM), Vec::<Id>::new());
        });
    });
}

/// The page around a message, or above or below the window, asked for since the last drain.
fn asked_page(queue: &mut RequestQueue) -> Option<dc_state::message_window::FetchSpec> {
    drain(queue).into_iter().find_map(|request| match request {
        Request::FetchMessages { spec } => Some(spec),
        _ => None,
    })
}

/// The message `spec` asks for the page around.
fn target(spec: &dc_state::message_window::FetchSpec) -> Option<Id> {
    spec.jump.as_ref().and_then(|jump| jump.message_id)
}

/// The DM moved to the page around the old message `at`, which starts the view.
fn read_old_history(root: &Entity<Root>, cx: &mut VisualTestContext, at: Id) {
    read_dm(root, cx);
    root.update(cx, |root, cx| {
        root.jump_to_message_id(DM, at, false, None);
        page_around(root, DM, at, cx);
        cx.notify();
    });
    for _ in 0..4 {
        run_frames(cx);
    }
    scroll_up_to_message(root, cx, at);
    root.update(cx, |root, _| {
        assert!(!root.jump_pending());
        assert!(root.stores.window(DM).has_more_after);
    });
}

/// The answer to a jump to `at`.
fn page_around(root: &mut Root, channel: Id, at: Id, cx: &mut gpui::Context<Root>) {
    let spec = dc_state::message_window::FetchSpec {
        channel,
        limit: 30,
        jump: Some(dc_state::message_window::Jump::to_message(at, false, None)),
        ..Default::default()
    };
    page_lands(root, spec, at + 14, cx);
}

/// The answer to `spec`: 30 messages ending at `newest`.
/// The answer of an edit, a hidden message and a changed relationship build the rows again: the reader stays in place.
#[test]
fn a_change_of_the_rows_keeps_a_scrolled_up_view_where_it_is() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        scroll_up_to_message(&root, cx, LAST - 40);
        root.update(cx, |root, cx| {
            let place = root.scroll_anchor();
            assert_eq!(place.map(|(message, _)| message), Some(LAST - 40));
            let saved = json!({"ok": true, "status": 200, "body": message(LAST - 38, DM, ME)});
            root.edit_answered(&format!("{DM}:{}", LAST - 38), &saved, cx);
            assert_eq!(root.scroll_anchor(), place, "an edit saved");
            let refused = json!({"ok": false, "status": 400, "body": {"code": 200000}});
            root.edit_answered(&format!("{DM}:{}", LAST - 38), &refused, cx);
            assert_eq!(root.scroll_anchor(), place, "an edit refused");
            assert!(root.app_toast.is_none(), "AutoMod's notice stands under the message");
            let limited = json!({"ok": false, "status": 429, "body": {"message": "You are being rate limited."}});
            root.edit_answered(&format!("{DM}:{}", LAST - 38), &limited, cx);
            assert_eq!(root.scroll_anchor(), place, "an edit that came too soon");
            let toast = root.app_toast.take().expect("the refusal is said");
            assert!(toast.critical && toast.message.ends_with("You are being rate limited."));
            root.set_relationship(OTHER + 50, true, cx);
            assert_eq!(root.scroll_anchor(), place, "somebody blocked");
        });
    });
}

fn page_lands(
    root: &mut Root,
    spec: dc_state::message_window::FetchSpec,
    newest: Id,
    cx: &mut gpui::Context<Root>,
) {
    let page = page_to(spec.channel, newest, 30);
    root.update(Update::MessagesLoaded { spec, page }, cx);
}

#[test]
fn a_new_session_keeps_the_place_in_old_history_and_loads_more_there() {
    const AT: Id = LAST - 5_000;
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_old_history(&root, cx, AT);
        let place = root.update(cx, |root, cx| {
            let place = root.scroll_anchor();
            assert_eq!(place.map(|(message, _)| message), Some(AT));
            crate::ui::last_channel::start_recording();
            drain(&mut queue);
            dispatch(root, "READY", ready(), cx);
            assert_eq!(root.scroll_anchor(), place);
            let spec = asked_page(&mut queue).expect("the window stays unloaded");
            assert_eq!(target(&spec), Some(AT));
            page_lands(root, spec, AT + 14, cx);
            let window = root.stores.window(DM);
            assert!(window.ready && window.has_more_before && window.has_more_after);
            assert!(!root.jump_pending(), "the view is not scrolled");
            assert_eq!(root.scroll_anchor(), place);
            cx.notify();
            place
        });
        run_frames(cx);
        root.update(cx, |root, _| assert_eq!(root.scroll_anchor(), place));
        scroll_up_to_message(&root, cx, AT - 15);
        let spec = asked_page(&mut queue).expect("scrolling loads nothing");
        assert!(spec.before.is_some() || spec.after.is_some());
    });
}

#[test]
fn a_new_session_keeps_the_place_when_the_newest_page_starts_after_it() {
    const AT: Id = LAST - 45;
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        scroll_up_to_message(&root, cx, AT);
        let place = root.update(cx, |root, cx| {
            let place = root.scroll_anchor();
            assert_eq!(place.map(|(message, _)| message), Some(AT));
            crate::ui::last_channel::start_recording();
            dispatch(root, "READY", ready(), cx);
            drain(&mut queue);
            // More arrived during the outage than the page holds.
            newest_page(root, DM, LAST + 80, cx);
            assert_eq!(root.scroll_anchor(), place);
            let spec = asked_page(&mut queue).expect("the place is lost");
            assert_eq!(target(&spec), Some(AT));
            page_lands(root, spec, AT + 14, cx);
            assert!(root.stores.window(DM).ready);
            assert_eq!(root.scroll_anchor(), place);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            cx.notify();
            place
        });
        run_frames(cx);
        root.update(cx, |root, _| assert_eq!(root.scroll_anchor(), place));
    });
}

#[test]
fn a_page_from_before_a_new_session_does_not_replace_the_window() {
    const AT: Id = LAST - 5_000;
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_old_history(&root, cx, AT);
        root.update(cx, |root, cx| {
            let place = root.scroll_anchor();
            crate::ui::last_channel::start_recording();
            dispatch(root, "READY", ready(), cx);
            drain(&mut queue);
            let older = dc_state::message_window::FetchSpec {
                channel: DM,
                before: Some(AT - 15),
                limit: 30,
                ..Default::default()
            };
            page_lands(root, older, AT - 16, cx);
            assert_eq!(root.scroll_anchor(), place);
        });
    });
}

#[test]
fn a_new_session_loads_a_channel_whose_jump_failed_or_is_landing() {
    const AT: Id = LAST - 5_000;
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            crate::ui::last_channel::start_recording();
            // The ids of these messages are too close in time to tell that the window does not reach the target.
            root.stores.windows.get_mut(&DM).unwrap().ready = false;
            root.jump_to_message_id(DM, AT, false, None);
            assert!(asked_page(&mut queue).is_some());
            root.update(Update::MessagesFailed { channel: DM }, cx);
            drain(&mut queue);
            dispatch(root, "READY", ready(), cx);
            assert!(
                drain(&mut queue)
                    .iter()
                    .any(|request| matches!(request, Request::LoadMessages { channel: DM })),
                "the failed jump keeps the window unloaded"
            );
            newest_page(root, DM, LAST, cx);
            assert!(root.stores.window(DM).ready);
            // The page of this one is in, and the view has yet to get to its message.
            root.jump_to_message_id(DM, AT, false, None);
            page_around(root, DM, AT, cx);
            assert!(root.jump_pending());
            drain(&mut queue);
            dispatch(root, "READY", ready(), cx);
            let spec = asked_page(&mut queue).expect("the window stays unloaded");
            assert_eq!(target(&spec), Some(AT));
            page_lands(root, spec, AT + 14, cx);
            assert!(root.stores.window(DM).ready);
            assert!(root.jump_pending(), "the jump still lands");
        });
    });
}

#[test]
fn the_first_ready_of_the_run_lands_the_open_channel_on_its_line() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            root.notification_focused = true;
            root.stores.read_states.ack_local(DM, LAST, false);
            root.select_home(Some(DM));
            // The page from before READY, read.
            newest_page(root, DM, LAST, cx);
            assert!(!root.jump_pending());
            let mut ready = ready();
            ready["read_state"] = json!({"entries": [
                {"id": DM.to_string(), "last_message_id": (LAST - 40).to_string(), "mention_count": 0},
            ]});
            dispatch(root, "READY", ready, cx);
            newest_page(root, DM, LAST, cx);
            assert!(root.jump_pending());
            assert_eq!(root.divider_after(), Some(LAST - 40));
        });
    });
}

/// The start draws what the last run kept, with the acks of that run's READY; the page asked for at the start can come
/// before this run's READY. The channel opens on the messages unread now, not on those unread at the last start.
#[test]
fn a_start_from_the_cache_lands_on_the_ack_of_the_new_session() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            root.notification_focused = true;
            root.stores.read_states.ack_local(DM, LAST - 48, false);
            root.hydrated_from_cache = true;
            root.select_home(Some(DM));
            newest_page(root, DM, LAST, cx);
            assert_eq!(root.divider_after(), None);
            assert!(!root.jump_pending());
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            let mut ready = ready();
            ready["read_state"] = json!({"entries": [
                {"id": DM.to_string(), "last_message_id": (LAST - 36).to_string(), "mention_count": 36},
            ]});
            dispatch(root, "READY", ready, cx);
            newest_page(root, DM, LAST, cx);
            assert_eq!(root.divider_after(), Some(LAST - 36));
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert_eq!(root.divider_after(), Some(LAST - 36));
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST - 36);
            assert_eq!(acks(&mut queue, DM), Vec::<Id>::new());
            // The row under the line starts the view, with the line's 32px above it.
            let line = root
                .rows
                .iter()
                .position(|row| matches!(row, Row::NewDivider { .. }))
                .unwrap();
            let line = root.list.bounds_for_item(line).unwrap().top();
            let top = f32::from(line - root.list.viewport_bounds().top());
            assert!((top - 32.).abs() < 1.5, "the line is {top}px under the top");
        });
    });
}

/// Whether a post of a message in `channel` was queued since the last drain.
fn sent_to(queue: &mut RequestQueue, channel: Id) -> bool {
    drain(queue)
        .into_iter()
        .any(|request| matches!(request, Request::SendLocal { channel: to, .. } if to == channel))
}

/// The open DM cut off from its newest message with the page of the present on its way (`loadStart` with a jump).
fn load_the_present(root: &mut Root) {
    let window = root.stores.windows.get_mut(&DM).unwrap();
    window.has_more_after = true;
    window.loading_more = true;
    window.ready = false;
}

#[test]
fn a_send_while_the_present_loads_waits_for_the_page_and_shows_its_row() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            load_the_present(root);
            drain(&mut queue);
            root.start_local_send(DM, "hello".into(), Vec::new(), None, Vec::new());
            // Module 138399 `whenReady`: the message waits for the channel's page.
            assert!(!sent_to(&mut queue, DM));
            let spec = dc_state::message_window::FetchSpec {
                channel: DM,
                limit: 50,
                jump: Some(dc_state::message_window::Jump::to_present()),
                ..Default::default()
            };
            root.update(
                Update::MessagesLoaded {
                    spec,
                    page: page(DM, 50),
                },
                cx,
            );
            assert!(root.stores.messages[&DM].last().unwrap().id > LAST);
            assert!(sent_to(&mut queue, DM));
        });
    });
    // Only that channel waits.
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, _| {
            load_the_present(root);
            drain(&mut queue);
            root.start_local_send(DM, "hello".into(), Vec::new(), None, Vec::new());
            root.start_local_send(CHAT, "elsewhere".into(), Vec::new(), None, Vec::new());
            assert!(sent_to(&mut queue, CHAT));
        });
    });
    // A page that fails lets it go.
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            load_the_present(root);
            drain(&mut queue);
            root.start_local_send(DM, "hello".into(), Vec::new(), None, Vec::new());
            assert!(!sent_to(&mut queue, DM));
            root.update(Update::MessagesFailed { channel: DM }, cx);
            assert!(sent_to(&mut queue, DM));
        });
    });
}

#[test]
fn a_thread_beside_the_chat_scrolled_up_keeps_its_newest_messages() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open_thread_side(&root, cx, 50);
        root.update(cx, |root, cx| {
            root.side_view(SideKind::Thread)
                .unwrap()
                .list
                .scroll_to(gpui::ListOffset {
                    item_ix: 0,
                    offset_in_item: gpui::px(0.),
                });
            for arrived in 1..=80 {
                dispatch(root, "MESSAGE_CREATE", message(LAST + arrived, THREAD, OTHER), cx);
            }
            let window = &root.stores.windows[&THREAD];
            assert!(!window.has_more_after);
            assert_eq!(root.stores.messages[&THREAD].last().unwrap().id, LAST + 80);
            assert_eq!(root.stores.messages[&THREAD].first().unwrap().id, LAST - 49);
        });
    });
}

#[test]
fn an_own_send_reads_the_channel_locally_and_an_upload_waits_for_its_message() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        scroll_up(&root, cx, 30);
        root.update(cx, |root, cx| {
            dispatch(root, "MESSAGE_CREATE", message(LAST + 1, DM, OTHER), cx);
            assert_eq!(root.keys.pending_live_read, Some((ME, DM)));
            assert!(root.stores.is_unread(DM));
            drain(&mut queue);
            // A send with files is not dispatched before its message exists (module 138399 `eagerDispatch`).
            let upload = crate::net::Upload {
                path: "missing.png".into(),
                ..Default::default()
            };
            root.start_local_send(DM, String::new(), vec![upload], None, Vec::new());
            assert!(root.stores.is_unread(DM));
            assert_eq!(root.keys.pending_live_read, Some((ME, DM)));
            assert_eq!(root.divider_after(), Some(LAST));
            // A message of text alone is read at once, locally (module 218461 `eZ`, `local: true`).
            root.start_local_send(DM, "hello".into(), Vec::new(), None, Vec::new());
            assert!(!root.stores.is_unread(DM));
            assert_eq!(root.keys.pending_live_read, None);
            assert_eq!(root.divider_after(), None);
            assert_eq!(acks(&mut queue, DM), Vec::<Id>::new());
        });
    });
}

#[test]
fn an_upload_sent_while_scrolled_up_keeps_the_place_and_the_line_until_its_message_arrives() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        scroll_up(&root, cx, 30);
        let place = root.update(cx, |root, cx| {
            dispatch(root, "MESSAGE_CREATE", message(LAST + 1, DM, OTHER), cx);
            assert_eq!(root.divider_after(), Some(LAST));
            drain(&mut queue);
            let place = root.scroll_anchor().map(|(id, _)| id);
            assert!(place.is_some());
            let upload = crate::net::Upload {
                path: "missing.png".into(),
                ..Default::default()
            };
            root.start_local_send(DM, String::new(), vec![upload], None, Vec::new());
            cx.notify();
            place
        });
        run_frames(cx);
        // Module 891522 `componentDidUpdate` scrolls to the bottom for a new last message in state SENDING, and an
        // upload has none (module 138399 dispatches no message before its files are up): the list stays, unread.
        root.update(cx, |root, cx| {
            assert!(!root.is_at_bottom());
            assert_eq!(root.scroll_anchor().map(|(id, _)| id), place);
            assert!(root.stores.is_unread(DM));
            assert_eq!(acks(&mut queue, DM), Vec::<Id>::new());
            assert_eq!(root.divider_after(), Some(LAST));
            // The upload's message: module 218461 `MESSAGE_CREATE` of the account's own message is a local ack.
            dispatch(root, "MESSAGE_CREATE", message(LAST + 2, DM, ME), cx);
            assert!(!root.stores.is_unread(DM));
            assert_eq!(root.divider_after(), None);
        });
    });
}

#[test]
fn a_send_during_the_landing_on_the_new_line_leaves_the_list_at_its_bottom() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            root.stores.load_messages(DM, &page(DM, 50));
            root.stores.read_states.ack_local(DM, LAST - 30, false);
            root.notification_focused = true;
            root.select_home(Some(DM));
            assert!(root.jump_pending());
            root.start_local_send(DM, "hello".into(), Vec::new(), None, Vec::new());
            assert!(!root.jump_pending());
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(root.is_at_bottom());
            assert_eq!(root.divider_after(), None);
        });
    });
}

#[test]
fn a_send_to_a_list_cut_off_from_the_present_keeps_the_place() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        scroll_up(&root, cx, 30);
        let place = root.update(cx, |root, cx| {
            // The list shows an older page, without the newest message (module 755364 `hasMoreAfter`).
            root.stores.windows.get_mut(&DM).unwrap().has_more_after = true;
            let place = root.scroll_anchor().map(|(id, _)| id);
            assert!(place.is_some());
            root.start_local_send(DM, "hello".into(), Vec::new(), None, Vec::new());
            cx.notify();
            place
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(!root.is_at_bottom());
            assert_eq!(root.scroll_anchor().map(|(id, _)| id), place);
        });
    });
}

#[test]
fn a_clip_send_that_ends_or_fails_keeps_a_scrolled_up_list_in_place() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        scroll_up(&root, cx, 30);
        let clip = || crate::net::Upload {
            path: "clip.mp4".into(),
            ..Default::default()
        };
        let (place, sent, failed) = root.update(cx, |root, cx| {
            let place = root.scroll_anchor().map(|(id, _)| id);
            assert!(place.is_some());
            let sent = root.start_prepared_send(DM, String::new(), vec![clip()], None);
            let failed = root.start_prepared_send(DM, String::new(), vec![clip()], None);
            cx.notify();
            (place, sent.unwrap(), failed.unwrap())
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            assert_eq!(root.scroll_anchor().map(|(id, _)| id), place);
            root.finish_prepared_send(sent, vec![clip()], cx);
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            assert!(!root.is_at_bottom());
            assert_eq!(root.scroll_anchor().map(|(id, _)| id), place);
            root.abort_prepared_send(failed, cx);
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(!root.is_at_bottom());
            assert_eq!(root.scroll_anchor().map(|(id, _)| id), place);
        });
    });
}

#[test]
fn a_send_reads_up_to_a_newer_message_than_the_clock_that_the_panel_lacks() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open_thread_side(&root, cx, 30);
        root.update(cx, |root, _| {
            // The thread's newest message is an hour ahead of this machine's clock, and its panel does not hold it.
            let now = chrono::Utc::now().timestamp_millis() as u64;
            let ahead = dc_state::read_state::snowflake_at(now + 3_600_000);
            root.stores.windows.get_mut(&THREAD).unwrap().has_more_after = true;
            root.stores.read_states.latest.insert(THREAD, ahead);
            assert!(root.stores.is_unread(THREAD));
            root.start_local_send(THREAD, "hello".into(), Vec::new(), None, Vec::new());
            assert!(root.stores.read_states.acked(THREAD, 0) > ahead);
            assert!(!root.stores.is_unread(THREAD));
        });
    });
}

const FORUM: Id = 40;
const POST: Id = 800;
const VOICE: Id = 50;

/// A forum in the server with one post, opened before (acked at `acked`) and joined or not, its page loaded.
fn forum_post(root: &mut Root, joined: bool, acked: Id) {
    root.stores.dispatch(
        "CHANNEL_CREATE",
        &json!({"id": FORUM.to_string(), "guild_id": GUILD.to_string(), "type": 15, "name": "forum", "position": 1}),
    );
    let mut post = json!({
        "id": POST.to_string(), "guild_id": GUILD.to_string(), "parent_id": FORUM.to_string(), "type": 11,
        "name": "post", "owner_id": OTHER.to_string(), "thread_metadata": {"archived": false},
    });
    if joined {
        post["member"] = json!({"flags": 1, "join_timestamp": "2026-11-01T12:00:00Z"});
    }
    root.stores.dispatch("THREAD_CREATE", &post);
    root.stores.load_messages(POST, &page(POST, 50));
    root.stores.read_states.ack_local(POST, acked, false);
}

#[test]
fn an_opened_forum_post_not_joined_is_read_where_it_lands() {
    with_window(open_post::<false>);
    with_window(open_post::<true>);
}

/// Opens the post with 40 unread replies: module 218461 `eP` skips the bottom test for a post not joined
/// (`!(i && !e._isJoinedThread) && !isAtBottom`), so only a joined one waits for the bottom.
fn open_post<const JOINED: bool>(cx: &mut gpui::TestAppContext) {
    let (root, mut queue, cx) = root(cx);
    cx.update(|window, _| window.activate_window());
    root.update(cx, |root, cx| {
        forum_post(root, JOINED, LAST - 40);
        root.notification_focused = true;
        drain(&mut queue);
        root.select(GUILD, Some(POST));
        assert!(root.jump_pending());
        assert_eq!(root.divider_after(), Some(LAST - 40));
        cx.notify();
    });
    run_frames(cx);
    root.update(cx, |root, _| {
        assert!(!root.is_at_bottom());
        assert_eq!(root.divider_after(), Some(LAST - 40));
        if JOINED {
            assert_eq!(root.stores.read_states.acked(POST, 0), LAST - 40);
            assert_eq!(acks(&mut queue, POST), Vec::<Id>::new());
        } else {
            assert_eq!(root.stores.read_states.acked(POST, 0), LAST);
            assert_eq!(acks(&mut queue, POST), vec![LAST]);
        }
    });
}

/// The server's voice channel, its chat loaded and acked at `acked` with `mentions` mentions, then opened.
fn open_voice(root: &mut Root, acked: Id, mentions: u64) {
    root.stores.dispatch(
        "CHANNEL_CREATE",
        &json!({"id": VOICE.to_string(), "guild_id": GUILD.to_string(), "type": 2, "name": "voice", "position": 2}),
    );
    root.stores.load_messages(VOICE, &page(VOICE, 50));
    root.stores.read_states.ack_local(VOICE, acked, false);
    root.stores
        .read_states
        .states
        .get_mut(&VOICE)
        .unwrap()
        .mention_count = mentions;
    root.notification_focused = true;
    root.select(GUILD, Some(VOICE));
    assert!(root.voice_view_open());
}

#[test]
fn a_call_view_with_its_chat_closed_leaves_the_voice_chat_unread() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            open_voice(root, LAST, 0);
            drain(&mut queue);
            let mut arrived = message(LAST + 1, VOICE, OTHER);
            arrived["guild_id"] = json!(GUILD.to_string());
            dispatch(root, "MESSAGE_CREATE", arrived, cx);
            // Module 218461 `eP`: "Fullscreen video" while the chat is closed.
            assert_eq!(root.stores.read_states.acked(VOICE, 0), LAST);
            assert_eq!(acks(&mut queue, VOICE), Vec::<Id>::new());
        });
    });
    // Opening it reads nothing (module 218461 `CHANNEL_SELECT` runs `eq` for an app channel only); joining it
    // (`VOICE_CHANNEL_SELECT`) reads its chat when nothing there mentions the account (`eq`).
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, _| {
            drain(&mut queue);
            open_voice(root, LAST - 5, 1);
            root.voice_channel_selected(VOICE);
            assert_eq!(root.stores.read_states.acked(VOICE, 0), LAST - 5);
            assert_eq!(acks(&mut queue, VOICE), Vec::<Id>::new());
        });
    });
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, _| {
            drain(&mut queue);
            open_voice(root, LAST - 5, 0);
            assert_eq!(root.stores.read_states.acked(VOICE, 0), LAST - 5);
            assert_eq!(acks(&mut queue, VOICE), Vec::<Id>::new());
            root.voice_channel_selected(VOICE);
            assert_eq!(root.stores.read_states.acked(VOICE, 0), LAST);
            assert_eq!(acks(&mut queue, VOICE), vec![LAST]);
        });
    });
}

#[test]
fn a_thread_beside_the_chat_is_read_at_its_bottom_unless_idle_and_by_escape() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_thread_side(&root, cx, 30);
        root.update(cx, |root, cx| {
            root.stores.read_states.ack_local(THREAD, LAST - 5, false);
            root.go_idle_for_test(1);
            drain(&mut queue);
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            // Module 218461 `eP`: "Is idle".
            assert_eq!(root.stores.read_states.acked(THREAD, 0), LAST - 5);
            root.note_activity();
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert_eq!(root.stores.read_states.acked(THREAD, 0), LAST);
            assert_eq!(acks(&mut queue, THREAD), vec![LAST]);
        });
    });
    // Escape reads it as it reads the chat (module 92960 `b(c)`), and the panel stays.
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        open_thread_side(&root, cx, 30);
        run_frames(cx);
        root.update_in(cx, |root, window, cx| {
            root.notification_focused = false;
            root.stores.read_states.ack_local(THREAD, LAST - 5, false);
            assert!(root.escape_chain(window, cx));
            assert_eq!(root.stores.read_states.acked(THREAD, 0), LAST);
            assert!(root.side_view(SideKind::Thread).is_some());
        });
    });
}

#[test]
fn a_thread_panel_off_the_screen_is_read_neither_by_focus_nor_by_escape() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_thread_side(&root, cx, 30);
        run_frames(cx);
        root.update(cx, |root, cx| {
            // A page without the chat (Browse Channels) has no panel beside it.
            root.channel = None;
            root.notification_focused = false;
            root.stores.read_states.ack_local(THREAD, LAST - 5, false);
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            assert!(root.side_view(SideKind::Thread).is_none());
            drain(&mut queue);
            root.notification_focus_changed(true, cx);
            cx.notify();
        });
        run_frames(cx);
        root.update_in(cx, |root, window, cx| {
            assert_eq!(acks(&mut queue, THREAD), Vec::<Id>::new());
            root.escape_chain(window, cx);
            assert_eq!(root.stores.read_states.acked(THREAD, 0), LAST - 5);
        });
    });
}

#[test]
fn escape_takes_a_thread_panel_cut_off_from_its_newest_messages_to_the_present() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_thread_side(&root, cx, 100);
        root.update(cx, |root, cx| {
            // Scrolled up past its ceiling, the panel's window stopped short of the present.
            let side = root.side_view(SideKind::Thread).unwrap();
            side.list.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: gpui::px(0.),
            });
            root.stores.windows.get_mut(&THREAD).unwrap().has_more_after = true;
            cx.notify();
        });
        run_frames(cx);
        let spec = root.update_in(cx, |root, window, cx| {
            drain(&mut queue);
            assert!(root.escape_chain(window, cx));
            assert!(root.side_view(SideKind::Thread).is_some());
            cx.notify();
            // Module 92960 `b(c)`: `jumpToPresent` for the thread while it `hasMoreAfter`.
            drain(&mut queue)
                .into_iter()
                .find_map(|request| match request {
                    Request::FetchMessages { spec }
                        if spec.channel == THREAD
                            && spec.jump.as_ref().is_some_and(|jump| jump.present) =>
                    {
                        Some(spec)
                    }
                    _ => None,
                })
                .unwrap()
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            root.update(
                Update::MessagesLoaded {
                    spec,
                    page: page_to(THREAD, LAST + 200, 50),
                },
                cx,
            );
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(!root.stores.windows[&THREAD].has_more_after);
            let side = root.side_view(SideKind::Thread).unwrap();
            let messages = &root.stores.messages[&THREAD];
            let newest = side.rows.iter().rev().find_map(|row| match row {
                Row::Message { index, .. } => messages.get(*index).map(|message| message.id),
                _ => None,
            });
            assert_eq!(newest, Some(LAST + 200));
            assert!(list_at_bottom(&side.list));
        });
    });
}

#[test]
fn escape_after_the_ceiling_cut_takes_the_thread_panel_to_the_present_from_its_cache() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        let ceiling = dc_state::message_window::BESIDE_ONLY_LIMIT as Id;
        open_thread_side(&root, cx, ceiling);
        root.update(cx, |root, cx| {
            root.side_view(SideKind::Thread)
                .unwrap()
                .list
                .scroll_to(gpui::ListOffset {
                    item_ix: 0,
                    offset_in_item: gpui::px(0.),
                });
            // One message past the ceiling: the newest goes to the cache and the window stops short of the present.
            dispatch(root, "MESSAGE_CREATE", message(LAST + 1, THREAD, OTHER), cx);
            let window = &root.stores.windows[&THREAD];
            assert!(window.has_more_after);
            assert_eq!(root.stores.messages[&THREAD].last().unwrap().id, LAST);
            cx.notify();
        });
        run_frames(cx);
        root.update_in(cx, |root, window, cx| {
            drain(&mut queue);
            assert!(root.escape_chain(window, cx));
            // The cache holds the present: nothing is asked of the server.
            let asked = drain(&mut queue).into_iter().any(|request| {
                matches!(request, Request::FetchMessages { spec } if spec.channel == THREAD)
            });
            assert!(!asked);
            assert!(!root.stores.windows[&THREAD].has_more_after);
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            let side = root.side_view(SideKind::Thread).unwrap();
            let messages = &root.stores.messages[&THREAD];
            let newest = side.rows.iter().rev().find_map(|row| match row {
                Row::Message { index, .. } => messages.get(*index).map(|message| message.id),
                _ => None,
            });
            assert_eq!(newest, Some(LAST + 1));
            assert!(list_at_bottom(&side.list));
        });
    });
}

/// The message drawn by the first message row at or below the top of the thread beside the chat.
fn side_top_message(root: &Root) -> Option<Id> {
    let side = root.side_view(SideKind::Thread)?;
    let messages = root.stores.messages.get(&side.channel)?;
    side.rows
        .iter()
        .skip(side.list.logical_scroll_top().item_ix)
        .find_map(|row| match row {
            Row::Message { index, .. } => messages.get(*index).map(|message| message.id),
            _ => None,
        })
}

/// The DM open in the chat, then `THREAD` opened beside it acked at `acked`, and its newest 100 messages arriving.
fn open_unread_thread_side(
    root: &Entity<Root>,
    queue: &mut RequestQueue,
    cx: &mut VisualTestContext,
    acked: Id,
) {
    open_dm(root, cx);
    root.update(cx, |root, cx| {
        root.stores.read_states.ack_local(THREAD, acked, false);
        root.stores.read_states.latest.insert(THREAD, LAST);
        root.open_thread_side(THREAD, cx);
        drain(queue);
        root.update(
            Update::Messages {
                channel: THREAD,
                page: page(THREAD, 100),
                started_ms: 0,
            },
            cx,
        );
        cx.notify();
    });
    run_frames(cx);
}

#[test]
fn a_thread_taller_than_the_panel_opens_on_its_first_unread_message_and_waits_for_the_bottom() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_unread_thread_side(&root, &mut queue, cx, LAST - 45);
        // Module 891522 `restoreScroll` with `hasUnreads`: the list lands on its unread messages, and module 218461
        // `eP` reads nothing until it is at its bottom ("Not at bottom").
        root.update(cx, |root, _| {
            assert!(!list_at_bottom(&root.side_view(SideKind::Thread).unwrap().list));
            assert_eq!(side_top_message(root), Some(LAST - 44));
            assert_eq!(root.stores.read_states.acked(THREAD, 0), LAST - 45);
            assert_eq!(acks(&mut queue, THREAD), Vec::<Id>::new());
        });
        root.update(cx, |root, cx| {
            root.side_view(SideKind::Thread).unwrap().list.scroll_to_end();
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert_eq!(root.stores.read_states.acked(THREAD, 0), LAST);
            assert_eq!(acks(&mut queue, THREAD), vec![LAST]);
        });
    });
}

#[test]
fn a_delete_above_a_scrolled_up_thread_keeps_its_place_and_reads_nothing() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_unread_thread_side(&root, &mut queue, cx, LAST - 45);
        root.update(cx, |root, cx| {
            let side = root.side_view(SideKind::Thread).unwrap();
            let messages = &root.stores.messages[&THREAD];
            let row = side
                .rows
                .iter()
                .position(|row| matches!(row, Row::Message { index, .. } if messages[*index].id == LAST - 70))
                .unwrap();
            side.list.scroll_to(gpui::ListOffset {
                item_ix: row,
                offset_in_item: gpui::px(0.),
            });
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            assert_eq!(side_top_message(root), Some(LAST - 70));
            drain(&mut queue);
            dispatch(
                root,
                "MESSAGE_DELETE",
                json!({"id": (LAST - 80).to_string(), "channel_id": THREAD.to_string()}),
                cx,
            );
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(!root.stores.messages[&THREAD].iter().any(|message| message.id == LAST - 80));
            assert!(!list_at_bottom(&root.side_view(SideKind::Thread).unwrap().list));
            assert_eq!(side_top_message(root), Some(LAST - 70));
            assert_eq!(root.stores.read_states.acked(THREAD, 0), LAST - 45);
            assert_eq!(acks(&mut queue, THREAD), Vec::<Id>::new());
        });
    });
}

#[test]
fn an_unread_thread_opens_on_the_page_around_its_ack() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        let requested = select_unread_thread(&root, &mut queue, cx);
        assert_eq!(requested.message_id, Some(LAST - 100));
        assert_eq!(requested.offset, Some(1));
        assert!(!requested.flash);
        // Module 730276 `is`: it lands where a jump to the message after the ack lands.
        let landed = land_thread(&root, cx, requested);
        let (root, mut queue, cx) = self::root(cx);
        select_unread_thread(&root, &mut queue, cx);
        let after_ack = land_thread(
            &root,
            cx,
            dc_state::message_window::Jump::to_message(LAST - 99, false, None),
        );
        assert!(landed.is_some());
        assert_eq!(landed, after_ack);
    });
}

/// `THREAD` in the server, joined, acked 100 messages back and nothing of it loaded, then opened: the jump of the
/// page it asks for.
fn select_unread_thread(
    root: &Entity<Root>,
    queue: &mut RequestQueue,
    cx: &mut VisualTestContext,
) -> dc_state::message_window::Jump {
    cx.update(|window, _| window.activate_window());
    root.update(cx, |root, _| {
        root.stores.dispatch(
            "THREAD_CREATE",
            &json!({
                "id": THREAD.to_string(), "guild_id": GUILD.to_string(), "parent_id": CHAT.to_string(),
                "type": 11, "name": "thread", "thread_metadata": {"archived": false},
                "member": {"flags": 1, "join_timestamp": "2026-11-01T12:00:00Z"},
            }),
        );
        root.stores.read_states.ack_local(THREAD, LAST - 100, false);
        root.stores.read_states.latest.insert(THREAD, LAST);
        root.notification_focused = true;
        drain(queue);
        root.select(GUILD, Some(THREAD));
        // Module 123363 `P`: "Jumping to most recent message in thread".
        drain(queue)
            .into_iter()
            .find_map(|request| match request {
                Request::FetchMessages { spec } if spec.channel == THREAD => spec.jump,
                _ => None,
            })
            .unwrap()
    })
}

/// The page around `LAST - 100` arrives for `jump`; the message the view then starts at.
fn land_thread(
    root: &Entity<Root>,
    cx: &mut VisualTestContext,
    jump: dc_state::message_window::Jump,
) -> Option<Id> {
    root.update(cx, |root, cx| {
        let spec = dc_state::message_window::FetchSpec {
            channel: THREAD,
            limit: 50,
            jump: Some(jump),
            last_message_id: Some(LAST),
            ..Default::default()
        };
        root.update(
            Update::MessagesLoaded {
                spec,
                page: page_to(THREAD, LAST - 75, 50),
            },
            cx,
        );
        cx.notify();
    });
    run_frames(cx);
    root.update(cx, |root, _| {
        assert!(!root.jump_pending());
        root.scroll_anchor().map(|(message, _)| message)
    })
}

/// The DM opened with `unread` messages after its ack, of a page of 50 that has older messages before it, then
/// landed on.
fn open_unread_dm(root: &Entity<Root>, queue: &mut RequestQueue, cx: &mut VisualTestContext, acked: Id) {
    cx.update(|window, _| window.activate_window());
    root.update(cx, |root, cx| {
        root.stores.load_messages(DM, &page(DM, 50));
        root.stores.read_states.ack_local(DM, acked, false);
        assert!(root.stores.window(DM).has_more_before);
        root.notification_focused = true;
        drain(queue);
        root.select_home(Some(DM));
        assert!(root.jump_pending());
        cx.notify();
    });
    run_frames(cx);
}

fn older_page_asked(queue: &mut RequestQueue, channel: Id) -> bool {
    drain(queue).into_iter().any(|request| {
        matches!(request, Request::FetchMessages { spec } if spec.channel == channel && spec.before.is_some())
    })
}

#[test]
fn a_first_unread_message_in_a_closed_fold_lands_on_the_line_above_the_fold() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        const BLOCKED: Id = 77;
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            root.stores.relationships.insert(BLOCKED, 2);
            root.stores.load_messages(DM, &page(DM, 50));
            if let Some(list) = root.stores.messages.get_mut(&DM)
                && let Some(message) = list.iter_mut().find(|message| message.id == LAST - 39)
            {
                message.author.id = BLOCKED;
            }
            root.stores.read_states.ack_local(DM, LAST - 40, false);
            root.notification_focused = true;
            drain(&mut queue);
            root.select_home(Some(DM));
            assert!(root.jump_pending());
            cx.notify();
        });
        run_frames(cx);
        // Module 730276 `scrollToNewMessages` scrolls to the line's own element, drawn above the fold.
        root.update(cx, |root, _| {
            assert!(!root.jump_pending());
            assert!(!root.is_at_bottom());
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST - 40);
            assert_eq!(acks(&mut queue, DM), Vec::<Id>::new());
        });
    });
}

#[test]
fn a_channel_never_read_shows_the_bar_from_its_join_date() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, _| {
            root.stores.load_messages(CHAT, &page(CHAT, 50));
            root.stores.read_states.latest.insert(CHAT, LAST);
            assert!(!root.stores.read_states.states.contains_key(&CHAT));
            root.notification_focused = true;
            root.select(GUILD, Some(CHAT));
            // Module 218461 `rebuildChannelState`: `ackMessageId ?? guessAckMessageId()`, as the line's.
            let bar = root.new_messages_bar_content(CHAT).unwrap();
            assert!(bar.label.starts_with("50+ new messages since"), "{}", bar.label);
        });
    });
}

#[test]
fn landing_on_a_line_at_the_top_of_the_page_loads_no_older_page() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_unread_dm(&root, &mut queue, cx, LAST - 60);
        root.update(cx, |root, _| {
            assert!(!root.jump_pending());
            assert_eq!(root.divider_after(), Some(LAST - 60));
            // Module 730276 `getOffsetToTriggerLoading("top")` with `hasUnreads`: `topPlaceholderHeight - 16 - 2`.
            assert!(!older_page_asked(&mut queue, DM));
        });
    });
}

#[test]
fn a_scroll_after_a_failed_page_asks_for_it_again() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        assert!(root.update(cx, |root, _| root.stores.window(DM).has_more_before));
        scroll_up(&root, cx, 0);
        root.update(cx, |root, cx| {
            assert!(older_page_asked(&mut queue, DM));
            root.update(Update::MessagesFailed { channel: DM }, cx);
            assert!(root.stores.window(DM).error);
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(!older_page_asked(&mut queue, DM));
            assert!(root.stores.window(DM).error);
        });
        // Module 730276's scroll loading has no error test: the next scroll asks again.
        scroll_up(&root, cx, 1);
        root.update(cx, |_, _| {
            assert!(older_page_asked(&mut queue, DM));
        });
    });
}

#[test]
fn a_rebuild_after_a_failed_page_keeps_the_top_placeholder_and_a_scroll_asks_again() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_unread_dm(&root, &mut queue, cx, LAST - 10);
        scroll_up(&root, cx, 0);
        root.update(cx, |root, cx| {
            assert_eq!(root.divider_after(), Some(LAST - 10));
            assert!(older_page_asked(&mut queue, DM));
            root.update(Update::MessagesFailed { channel: DM }, cx);
            // Any rebuild while the page is failed: a message arriving.
            dispatch(root, "MESSAGE_CREATE", message(LAST + 1, DM, OTHER), cx);
            assert!(root.stores.window(DM).error);
            // Module 891522: `Z = g.hasMoreBefore && null == q`, whatever the error.
            assert!(matches!(root.rows.first(), Some(Row::SkeletonBefore(_))));
            cx.notify();
        });
        run_frames(cx);
        // Module 891522's scroll loading has no error test: the view in the placeholder, off the place the page
        // failed at, asks again.
        scroll_up(&root, cx, 1);
        root.update(cx, |root, _| {
            assert!(older_page_asked(&mut queue, DM));
            assert_eq!(root.divider_after(), Some(LAST - 10));
        });
    });
}

#[test]
fn a_voice_chat_opened_after_its_call_view_shows_the_new_line() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            open_voice(root, LAST - 5, 0);
            // Module 218461 sets the line as the page loads (`rebuildChannelState`); the closed chat only holds the
            // ack ("Fullscreen video").
            assert_eq!(root.divider_after(), Some(LAST - 5));
            drain(&mut queue);
            root.vv.chat_open.insert(VOICE);
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, _| {
            assert!(root.voice_chat_docked());
            assert_eq!(root.stores.read_states.acked(VOICE, 0), LAST);
            assert_eq!(acks(&mut queue, VOICE), vec![LAST]);
            assert_eq!(root.divider_after(), Some(LAST - 5));
            assert!(root.rows.iter().any(|row| matches!(row, Row::NewDivider { .. })));
        });
    });
}

#[test]
fn the_bar_count_is_an_estimate_while_the_window_lacks_the_newest_message() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, _| {
            root.stores.read_states.ack_local(DM, LAST - 10, false);
            root.stores.read_states.latest.insert(DM, LAST + 100);
            root.stores.windows.get_mut(&DM).unwrap().has_more_after = true;
            // Module 218461 `rebuildChannelState`: `estimated = !hasPresent() || ...`.
            let bar = root.new_messages_bar_content(DM).unwrap();
            assert!(bar.label.starts_with("10+ new messages since"), "{}", bar.label);
        });
    });
}

#[test]
fn the_bar_click_jumps_past_the_ack() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        open_unread_dm(&root, &mut queue, cx, LAST - 60);
        root.update(cx, |root, _| {
            let bar = root.new_messages_bar_content(DM).unwrap();
            assert_eq!(bar.ack, LAST - 60);
            root.jump_past_ack(bar.ack);
            // Module 383055 `tw`: `jumpToMessage({messageId: ackMessageId, offset: 1})`.
            let window = root.stores.window(DM);
            assert_eq!(window.jump_target_id, Some(LAST - 60));
            assert_eq!(window.jump_target_offset, 1);
        });
    });
}

#[test]
fn a_message_seven_minutes_after_its_group_s_first_starts_a_new_group() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, _| {
            let at = |id: Id, time: &str| {
                let mut message = message(id, DM, OTHER);
                message["timestamp"] = json!(time);
                message
            };
            root.stores.load_messages(
                DM,
                &json!([
                    at(LAST, "2026-11-01T10:10:00Z"),
                    at(LAST - 1, "2026-11-01T10:05:00Z"),
                    at(LAST - 2, "2026-11-01T10:00:00Z"),
                ]),
            );
            root.stores.read_states.ack_local(DM, LAST, false);
            root.select_home(Some(DM));
            // Module 730276 tests against the group's first message (`ei.l` with `l`), 7 minutes (857069 `u`).
            let heads: Vec<bool> = root
                .rows
                .iter()
                .filter_map(|row| match row {
                    Row::Message { head, .. } => Some(*head),
                    _ => None,
                })
                .collect();
            assert_eq!(heads, vec![true, false, true]);
        });
    });
}

#[test]
fn a_page_loaded_while_idle_sets_the_line_and_waits() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, cx| {
            root.go_idle_for_test(1);
            drain(&mut queue);
            newest_page(root, DM, LAST + 1, cx);
            // Module 218461 `LOAD_MESSAGES_SUCCESS` rebuilds the line whatever the idle state; `eP` holds the ack.
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST);
            assert_eq!(root.divider_after(), Some(LAST));
            assert_eq!(acks(&mut queue, DM), Vec::<Id>::new());
        });
    });
}

#[test]
fn input_in_the_window_ends_idle_at_once() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        read_dm(&root, cx);
        root.update(cx, |root, _| {
            root.go_idle_for_test(1);
            assert!(root.idle_for_reads());
            drain(&mut queue);
        });
        // Module 885576: `mouseup` (with `keypress` and `wheel`) is activity, not only the ten-second beat.
        cx.simulate_mouse_up(
            gpui::point(gpui::px(300.), gpui::px(300.)),
            gpui::MouseButton::Left,
            gpui::Modifiers::default(),
        );
        root.update(cx, |root, cx| {
            assert!(!root.idle_for_reads());
            dispatch(root, "MESSAGE_CREATE", message(LAST + 1, DM, OTHER), cx);
            assert_eq!(root.stores.read_states.acked(DM, 0), LAST + 1);
            assert_eq!(root.divider_after(), None);
        });
    });
}

#[test]
fn rendered_tests_show_the_default_locale() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, _| {
            assert_eq!(root.interface_locale(), dc_intl::DEFAULT_LOCALE);
        });
    });
}

/// The session QoS states queued for the gateway since the last drain.
fn qos_sent(queue: &mut RequestQueue) -> Vec<dc_proto::qos::Qos> {
    drain(queue)
        .into_iter()
        .filter_map(|request| match request {
            Request::Qos(qos) => Some(qos),
            _ => None,
        })
        .collect()
}

#[test]
fn the_session_qos_follows_the_window_focus_and_the_call() {
    use dc_proto::qos::Qos;
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            drain(&mut queue);
            let focused = Qos {
                foregrounded: true,
                rtc_connected: false,
            };
            let in_call = Qos {
                foregrounded: false,
                rtc_connected: true,
            };
            // Nothing is reported before the window's activation is known.
            root.sync_qos();
            assert_eq!(qos_sent(&mut queue), Vec::<Qos>::new());
            // Module 903063 `Z`: every change of focus goes to the gateway, and only a change.
            root.qos_window_active(true);
            assert_eq!(qos_sent(&mut queue), [focused]);
            root.qos_window_active(true);
            assert_eq!(qos_sent(&mut queue), Vec::<Qos>::new());
            root.qos_window_active(false);
            assert_eq!(qos_sent(&mut queue), [Qos::default()]);
            root.qos_window_active(true);
            assert_eq!(qos_sent(&mut queue), [focused]);
            root.qos_window_active(false);
            assert_eq!(qos_sent(&mut queue), [Qos::default()]);
            // `J`: a call's RTC connection keeps the session active without focus.
            root.fake_dm_call(DM, cx);
            root.on_voice_event(0, dc_voice::Event::Ping { ms: 20.0 }, cx);
            assert_eq!(qos_sent(&mut queue), [in_call]);
            root.qos_window_active(true);
            assert_eq!(qos_sent(&mut queue), [focused.merged(in_call)]);
            root.end_voice_for_session_end(cx);
            assert_eq!(qos_sent(&mut queue), [focused]);
        });
    });
}

/// The expedited heartbeats asked of the gateway since the last drain.
fn expedites(queue: &mut RequestQueue) -> Vec<std::time::Duration> {
    drain(queue)
        .into_iter()
        .filter_map(|request| match request {
            Request::GatewayExpedite(timeout) => Some(timeout),
            _ => None,
        })
        .collect()
}

/// A message of text sent to the DM: its nonce, once the send is posted.
fn post_text(root: &Entity<Root>, queue: &mut RequestQueue, cx: &mut VisualTestContext) -> String {
    root.update(cx, |root, _| root.start_local_text(DM, "hello".into()));
    drain(queue)
        .into_iter()
        .find_map(|request| match request {
            Request::SendLocal { nonce, .. } => Some(nonce),
            _ => None,
        })
        .expect("the send is posted")
}

/// The account's message `id` in the DM, carrying the send's nonce: the REST answer's body and the gateway's echo.
fn own_message(id: Id, nonce: &str) -> serde_json::Value {
    let mut message = message(id, DM, ME);
    message["nonce"] = json!(nonce);
    message
}

fn answer(root: &Entity<Root>, cx: &mut VisualTestContext, id: Id, nonce: &str) {
    root.update(cx, |root, cx| {
        root.update(
            Update::SendResult {
                channel: DM,
                nonce: nonce.to_owned(),
                outcome: crate::send_policy::Outcome::Sent(own_message(id, nonce)),
            },
            cx,
        );
    });
}

fn echo(root: &Entity<Root>, cx: &mut VisualTestContext, id: Id, nonce: &str) {
    root.update(cx, |root, cx| {
        dispatch(root, "MESSAGE_CREATE", own_message(id, nonce), cx)
    });
}

fn wait(cx: &mut VisualTestContext, seconds: u64) {
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(seconds));
    cx.run_until_parked();
}

#[test]
fn a_sent_message_whose_echo_is_late_expedites_one_heartbeat() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| root.update(Update::GatewayConnected(true), cx));
        // The echo comes after the REST answer.
        let nonce = post_text(&root, &mut queue, cx);
        answer(&root, cx, LAST + 1, &nonce);
        wait(cx, 2);
        echo(&root, cx, LAST + 1, &nonce);
        wait(cx, 10);
        assert_eq!(expedites(&mut queue), Vec::<std::time::Duration>::new());
        // The echo comes before the REST answer.
        let nonce = post_text(&root, &mut queue, cx);
        echo(&root, cx, LAST + 2, &nonce);
        answer(&root, cx, LAST + 2, &nonce);
        wait(cx, 10);
        assert_eq!(expedites(&mut queue), Vec::<std::time::Duration>::new());
        // No echo: 5 s after the REST answer, one heartbeat that must be acknowledged within 5 s.
        let nonce = post_text(&root, &mut queue, cx);
        answer(&root, cx, LAST + 3, &nonce);
        wait(cx, 4);
        assert_eq!(expedites(&mut queue), Vec::<std::time::Duration>::new());
        wait(cx, 1);
        assert_eq!(
            expedites(&mut queue),
            [std::time::Duration::from_secs(5)]
        );
        // Another late echo within 30 s of it asks for nothing more.
        let nonce = post_text(&root, &mut queue, cx);
        answer(&root, cx, LAST + 4, &nonce);
        wait(cx, 10);
        assert_eq!(expedites(&mut queue), Vec::<std::time::Duration>::new());
        // While the gateway is not established, nothing is watched.
        root.update(cx, |root, cx| root.update(Update::GatewayConnected(false), cx));
        wait(cx, 30);
        let nonce = post_text(&root, &mut queue, cx);
        answer(&root, cx, LAST + 5, &nonce);
        wait(cx, 10);
        assert_eq!(expedites(&mut queue), Vec::<std::time::Duration>::new());
    });
}

/// Module 21299: Shift+click on a name in the chat puts a mention at the caret, on the avatar it opens the profile.
#[test]
fn a_shift_click_on_a_name_mentions_the_author_at_the_caret() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        cx.update(|window, _| window.activate_window());
        root.update(cx, |root, cx| {
            root.stores.load_messages(DM, &page(DM, 1));
            root.select_home(Some(DM));
            cx.notify();
        });
        run_frames(cx);
        root.update(cx, |root, cx| {
            root.composer.update(cx, |composer, cx| composer.insert("hey ", cx));
        });
        run_frames(cx);
        let shift = gpui::Modifiers {
            shift: true,
            ..Default::default()
        };
        let click = |cx: &mut VisualTestContext, key: String, modifiers| {
            let at = root.read_with(cx, |root, _| {
                root.tip_anchors.borrow()[&gpui::SharedString::from(key)].center()
            });
            cx.simulate_click(at, modifiers);
            run_frames(cx);
        };
        click(cx, format!("name-{LAST}"), shift);
        root.read_with(cx, |root, cx| {
            assert_eq!(root.composer.read(cx).text(), format!("hey <@{OTHER}> "));
            assert!(root.profile.is_none());
        });
        click(cx, format!("avatar-{LAST}"), shift);
        root.read_with(cx, |root, cx| {
            assert_eq!(root.composer.read(cx).text(), format!("hey <@{OTHER}> "));
            assert!(root.profile.is_some());
        });
    });
}
