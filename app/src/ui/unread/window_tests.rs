//! Clicks and wheel scroll over the floating unread bar.
use super::Root;
use crate::net::request_channel;
use gpui::{
    Entity, IntoElement, Modifiers, MouseButton, Render, ScrollDelta, ScrollEvent, ScrollHandle,
    ScrollSource, TestAppContext, TouchPhase, Window, div, point, prelude::*, px,
};

struct Host {
    root: Entity<Root>,
    scroll: ScrollHandle,
    behind_left: usize,
    behind_right: usize,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        crate::ui::motion::begin_frame(true);
        let bar = self.root.update(cx, |root, cx| root.new_messages_bar(cx));
        div()
            .w(px(800.))
            .h(px(600.))
            .relative()
            .child(
                div()
                    .id("chat-list")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .id("behind-messages")
                            .flex_none()
                            .w_full()
                            .h(px(2400.))
                            .on_click(cx.listener(|this, _, _, _| this.behind_left += 1))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|this, _, _, _| this.behind_right += 1),
                            ),
                    ),
            )
            .children(bar)
    }
}

fn window_test(test: fn(&mut TestAppContext)) {
    std::thread::Builder::new()
        .stack_size(128 << 20)
        .spawn(move || {
            let mut app = TestAppContext::single();
            test(&mut app);
            app.run_until_parked();
            app.update(|cx| cx.quit());
            app.run_until_parked();
        })
        .unwrap()
        .join()
        .unwrap();
}

fn seed_unread(root: &mut Root, channel: u64) {
    let old = dc_state::Message::from_value(&serde_json::json!({
        "id": "100",
        "channel_id": channel.to_string(),
        "type": 0,
        "content": "older",
        "author": { "id": "2", "username": "alice" },
        "attachments": [],
        "embeds": [],
        "timestamp": "2026-12-17T10:00:00+00:00"
    }))
    .unwrap();
    let newest = dc_state::Message::from_value(&serde_json::json!({
        "id": "200",
        "channel_id": channel.to_string(),
        "type": 0,
        "content": "newer",
        "author": { "id": "2", "username": "alice" },
        "attachments": [],
        "embeds": [],
        "timestamp": "2026-12-17T10:01:00+00:00"
    }))
    .unwrap();
    root.channel = Some(channel);
    root.stores.messages.insert(channel, vec![old, newest]);
    root.stores.read_states.states.insert(
        channel,
        dc_state::read_state::ReadState {
            acked: 100,
            mention_count: 0,
            low_importance: false,
            manual: true,
        },
    );
    root.stores.read_states.latest.insert(channel, 200);
}

#[test]
fn floating_unread_bar_blocks_clicks_but_scrolls_list_underneath() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        let channel = 777;
        root.update(app, |root, _| seed_unread(root, channel));

        let shown = root.clone();
        let scroll = ScrollHandle::new();
        let host_scroll = scroll.clone();
        let (host, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host {
                root: shown,
                scroll: host_scroll,
                behind_left: 0,
                behind_right: 0,
            }
        });
        cx.run_until_parked();

        let bar = cx
            .debug_bounds("new-messages-bar")
            .expect("no unread bar rendered");
        assert!(
            bar.top() >= px(0.) && bar.bottom() > px(20.),
            "unread bar not slid into view: {bar:?}"
        );
        // Empty padding on the left edge of the bar must block left and right clicks.
        let edge = point(bar.left() + px(4.), bar.center().y);
        cx.simulate_click(edge, Modifiers::none());
        cx.simulate_mouse_down(edge, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(edge, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_left, 0, "left click leaked through unread bar padding");
            assert_eq!(host.behind_right, 0, "right click leaked through unread bar padding");
        });

        // Clicks below the bar still reach the message list.
        cx.simulate_click(point(px(100.), px(200.)), Modifiers::none());
        cx.run_until_parked();
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_left, 1, "click below bar did not reach message list");
        });

        // Wheel over the floating bar still scrolls the list behind it.
        cx.simulate_mouse_move(bar.center(), None, Modifiers::none());
        cx.simulate_event(ScrollEvent {
            position: bar.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-120.))),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        cx.run_until_parked();
        assert!(
            scroll.offset().y < px(0.),
            "wheel over floating unread bar failed to scroll list (offset={:?})",
            scroll.offset()
        );

        // Clicking Mark As Read runs once and does not click the message behind it.
        let mark = cx
            .debug_bounds("mark-as-read")
            .expect("no mark-as-read button");
        cx.simulate_click(mark.center(), Modifiers::none());
        cx.run_until_parked();
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_left, 1, "mark-as-read click leaked behind bar");
        });
        root.read_with(cx, |root, _| {
            let state = root.stores.read_states.states.get(&channel);
            assert!(
                state.is_none_or(|s| !s.manual),
                "mark-as-read did not clear manual unread state"
            );
        });
    });
}
