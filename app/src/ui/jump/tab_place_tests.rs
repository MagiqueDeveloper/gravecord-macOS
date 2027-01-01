//! The built-in tabs on a whole `Root`: a tab gone back to shows its channel where it was left.
use super::first_page_tests::{CHAT, GUILD, root, with_window};
use crate::net::{Request, RequestQueue};
use crate::ui::Root;
use crate::ui::history::Route;
use dc_state::Id;
use gpui::{Entity, Keystroke, ListOffset, VisualTestContext, px};
use serde_json::{Value, json};

const DM: Id = 501;
const NEWEST: Id = 900_100;

fn message(id: Id) -> Value {
    json!({
        "id": id.to_string(), "channel_id": DM.to_string(),
        "author": {"id": "14", "username": "other"},
        "timestamp": "2026-11-01T12:00:00Z", "type": 0,
        "content": "A row of history\nof five lines\nso that a page\nis much taller\nthan the window"
    })
}

/// 50 messages up to `newest`, newest first as the route returns them.
fn page(newest: Id) -> Value {
    json!((0..50).map(|i| message(newest - i)).collect::<Vec<_>>())
}

/// The DM in the open tab with a page loaded, and the server's channel in a tab behind it.
fn two_tabs(root: &Entity<Root>, cx: &mut VisualTestContext) {
    root.update(cx, |root, cx| {
        root.ready = true;
        root.set_desktop_tabs_enabled(true, cx);
        root.stores.load_messages(DM, &page(NEWEST));
        root.stores.read_states.ack_local(DM, NEWEST, false);
        root.notification_focused = true;
        root.select_home(Some(DM));
        cx.notify();
    });
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        let route = Route {
            guild: Some(GUILD),
            channel: Some(CHAT),
            ..Route::default()
        };
        root.new_desktop_tab(route, true, cx);
        assert_eq!(root.channel_tabs.tabs.len(), 2);
    });
    cx.run_until_parked();
}

/// Scrolls to `row`, counted from the first message: the loading placeholders above it are a random number of rows.
fn scroll(root: &Entity<Root>, cx: &mut VisualTestContext, row: isize) {
    root.update(cx, |root, cx| {
        let first = root.first_message_row().unwrap();
        root.list.scroll_to(ListOffset {
            item_ix: first.checked_add_signed(row).unwrap(),
            offset_in_item: px(7.),
        });
        cx.notify();
    });
    cx.run_until_parked();
}

/// Ctrl+Tab, which must open `channel`.
fn next_tab(root: &Entity<Root>, cx: &mut VisualTestContext, channel: Id) {
    root.update(cx, |root, cx| {
        assert!(root.desktop_tab_shortcut(&Keystroke::parse("ctrl-tab").unwrap(), cx));
        assert_eq!(root.channel, Some(channel));
    });
    cx.run_until_parked();
}

/// The row at the top of the view, counted as [`scroll`] does, and how far into it the view starts.
fn top(root: &Entity<Root>, cx: &mut VisualTestContext) -> (isize, gpui::Pixels) {
    root.read_with(cx, |root, _| {
        let top = root.list.logical_scroll_top();
        let first = root.first_message_row().unwrap();
        (top.item_ix as isize - first as isize, top.offset_in_item)
    })
}

fn asked_around(queue: &mut RequestQueue) -> Option<dc_state::message_window::FetchSpec> {
    std::iter::from_fn(|| queue.try_recv()).find_map(|request| match request {
        Request::FetchMessages { spec } if spec.channel == DM => Some(spec),
        _ => None,
    })
}

#[test]
fn a_tab_opens_where_it_was_left() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        two_tabs(&root, cx);
        // The row above the first message asks for an older page, which never comes here.
        for row in [12, -1] {
            scroll(&root, cx, row);
            assert_eq!(top(&root, cx), (row, px(7.)));
            next_tab(&root, cx, CHAT);
            next_tab(&root, cx, DM);
            assert_eq!(top(&root, cx), (row, px(7.)));
        }
        // Two switches with nothing drawn between them, both ways.
        root.update(cx, |root, cx| {
            let key = Keystroke::parse("ctrl-tab").unwrap();
            for _ in 0..4 {
                assert!(root.desktop_tab_shortcut(&key, cx));
            }
        });
        cx.run_until_parked();
        assert_eq!(top(&root, cx), (-1, px(7.)));
    });
}

#[test]
fn a_new_message_does_not_move_the_place_and_stays_unread() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        two_tabs(&root, cx);
        scroll(&root, cx, 12);
        next_tab(&root, cx, CHAT);
        root.update(cx, |root, _| {
            root.stores.dispatch("MESSAGE_CREATE", &message(NEWEST + 1));
            assert!(root.stores.is_unread(DM));
        });
        next_tab(&root, cx, DM);
        assert_eq!(top(&root, cx), (12, px(7.)));
        root.read_with(cx, |root, _| assert!(root.stores.is_unread(DM)));
    });
}

#[test]
fn a_tab_left_at_the_bottom_opens_at_the_bottom() {
    with_window(|cx| {
        let (root, _queue, cx) = root(cx);
        two_tabs(&root, cx);
        scroll(&root, cx, 12);
        next_tab(&root, cx, CHAT);
        next_tab(&root, cx, DM);
        root.update(cx, |root, cx| {
            root.list.scroll_to_end();
            cx.notify();
        });
        cx.run_until_parked();
        next_tab(&root, cx, CHAT);
        next_tab(&root, cx, DM);
        root.read_with(cx, |root, _| assert!(root.is_at_bottom()));
    });
}

#[test]
fn the_page_around_the_place_is_asked_for_when_it_is_gone() {
    with_window(|cx| {
        let (root, mut queue, cx) = root(cx);
        two_tabs(&root, cx);
        scroll(&root, cx, 12);
        let reading = root.read_with(cx, |root, _| root.view_starts_at()).unwrap();
        next_tab(&root, cx, CHAT);
        root.update(cx, |root, _| root.stores.clear_messages(DM));
        asked_around(&mut queue);
        next_tab(&root, cx, DM);
        let spec = asked_around(&mut queue).expect("the page around the place");
        assert_eq!(spec.jump.as_ref().unwrap().message_id, Some(reading));
        // Off to the other tab and back before the page is there: the place stands.
        next_tab(&root, cx, CHAT);
        next_tab(&root, cx, DM);
        root.update(cx, |root, cx| root.window_loaded(spec, page(NEWEST), cx));
        cx.run_until_parked();
        assert_eq!(
            root.read_with(cx, |root, _| root.view_starts_at()),
            Some(reading)
        );
        assert_eq!(top(&root, cx).1, px(7.));
    });
}
