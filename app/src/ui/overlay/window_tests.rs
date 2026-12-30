//! Clicks on unlocked overlay widgets, titles, toolbar, and background, plus locked click-through.
use super::{CLIP_MARK, Root};
use crate::net::request_channel;
use dc_overlay::menus::Menu;
use dc_overlay::zones;
use gpui::{
    Entity, IntoElement, Modifiers, MouseButton, Render, TestAppContext, Window, div, point,
    prelude::*, px, size,
};

struct Host(Entity<Root>);

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let body = self
            .0
            .update(cx, |root, cx| root.overlay_body(1280., 720., window, cx));
        div().w(px(1280.)).h(px(720.)).child(body)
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

#[test]
fn unlocked_widgets_block_overlay_background_and_locked_passes_through() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, cx| {
            root.stores.current_user = Some(
                dc_state::User::from_value(&serde_json::json!({
                    "id": "1",
                    "username": "tester"
                }))
                .unwrap(),
            );
            root.overlay_change_layout(|layout| {
                layout.reset(&mut super::test_widget_ids());
                true
            });
            root.script_overlay(&["global", "on"], cx);
            root.script_overlay(&["game", "on"], cx);
            root.script_overlay(&["demo"], cx);
            assert!(
                root.overlay_target().is_some(),
                "overlay demo target not active"
            );
            root.overlay.locked = false;
            root.overlay.show_widgets = true;
            cx.notify();
        });

        let shown = root.clone();
        let (_, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        cx.simulate_resize(size(px(1280.), px(720.)));
        cx.run_until_parked();

        let widget = cx
            .debug_bounds("overlay-widget-VOICE_V3")
            .expect("no overlay widget bounds");
        let title = cx
            .debug_bounds("overlay-title-VOICE_V3")
            .expect("no overlay widget title bounds");
        let browse = cx
            .debug_bounds("overlay-widgets-browse-button")
            .expect("no overlay browse button");

        // Left and right presses on a widget's empty corner must not lock the overlay or open background menu.
        let corner = point(widget.left() + px(4.), widget.top() + px(4.));
        cx.simulate_click(corner, Modifiers::none());
        cx.simulate_mouse_down(corner, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(corner, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(!root.overlay.locked, "widget press locked overlay");
            assert!(
                root.overlay.menu.is_none(),
                "widget right press opened background menu"
            );
        });

        // Left and right presses on a widget title pill must not lock the overlay or open background menu.
        cx.simulate_click(title.center(), Modifiers::none());
        cx.simulate_mouse_down(title.center(), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(title.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(!root.overlay.locked, "title pill press locked overlay");
            assert!(
                root.overlay.menu.is_none(),
                "title pill right press opened background menu"
            );
        });

        // Right press on a toolbar button must not open the background menu.
        cx.simulate_mouse_down(browse.center(), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(browse.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(
                root.overlay.menu.is_none(),
                "toolbar right press opened background menu"
            );
        });

        // Empty background right press still opens the background menu, and left press still locks the overlay.
        let empty_bg = point(px(640.), px(520.));
        cx.simulate_mouse_down(empty_bg, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(empty_bg, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(
                root.overlay.menu.as_ref().map(|m| m.kind),
                Some(Menu::Background),
                "empty background right press did not open background menu"
            );
        });

        // Dismiss the background menu, then verify left press on empty background locks the overlay.
        root.update(cx, |root, cx| {
            root.overlay.menu = None;
            cx.notify();
        });
        cx.run_until_parked();

        cx.simulate_click(empty_bg, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.overlay.locked, "empty background click did not lock overlay");
            assert_eq!(
                root.overlay_hit(640., 520.),
                zones::Hit::Through,
                "locked overlay did not pass clicks outside zones through to the game"
            );
        });
    });
}

struct MainBlank;

impl Render for MainBlank {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
    }
}

#[test]
fn unlocked_text_notification_click_acks_jumps_and_focuses_main_window() {
    window_test(|app| {
        let (requests, mut queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        let main = app.add_window(|_, _| MainBlank);
        main.update(app, |_, window, cx| {
            super::super::memory_release::watch_window(&root, window, cx);
        })
        .unwrap();

        root.update(app, |root, cx| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": "10",
                        "name": "Guild",
                        "channels": [
                            {"id": "99", "type": 0, "name": "other"},
                            {"id": "100", "type": 0, "name": "general"}
                        ]
                    }],
                    "users": [{"id": "2", "username": "alice"}]
                }),
            );
            root.select(10, Some(99));
            root.overlay.chat_variant = Some(None);
            root.script_overlay(&["global", "on"], cx);
            root.script_overlay(&["game", "on"], cx);
            root.script_overlay(&["demo"], cx);
            root.overlay.shown = Some((
                dc_overlay::decision::Rect {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                },
                true,
            ));
            let author = root.stores.users[&2].clone();
            root.overlay_text_notice(
                (100, Some(555)),
                &author,
                "alice".to_owned(),
                "hello there".to_owned(),
                None,
                cx,
            );
            cx.notify();
        });

        let shown = root.clone();
        let (_, overlay_cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        overlay_cx.update(|window, _| window.activate_window());
        overlay_cx.run_until_parked();
        while queue.try_recv().is_some() {}

        // Locked click: acks the message and unlocks without activating the main window.
        let id = root.read_with(overlay_cx, |root, _| root.overlay.notices.entries()[0].id);
        root.update(overlay_cx, |root, cx| {
            root.overlay.locked = true;
            root.overlay_toast_action(id, super::ToastAction::Click, cx);
        });
        overlay_cx.run_until_parked();
        let mut locked_reqs = Vec::new();
        while let Some(req) = queue.try_recv() {
            locked_reqs.push(req);
        }
        root.read_with(overlay_cx, |root, _| {
            assert!(!root.overlay.locked, "locked text click should unlock");
            assert_eq!(
                root.stores.read_states.states.get(&100).map(|s| s.acked),
                Some(555),
                "locked text click should ack the message"
            );
            assert_eq!(
                root.channel,
                Some(99),
                "locked text click should not jump away from the current channel"
            );
        });
        assert!(
            locked_reqs.iter().any(|req| matches!(
                req,
                crate::net::Request::Ack {
                    channel: 100,
                    message: 555,
                    ..
                }
            )),
            "locked click should send Ack"
        );
        assert!(
            !main
                .update(overlay_cx, |_, window, _| window.is_window_active())
                .unwrap(),
            "locked click must not focus main window"
        );

        // Unlocked click: acks the message, selects the channel, jumps to the message, and focuses the main window.
        root.update(overlay_cx, |root, cx| {
            root.overlay.locked = false;
            root.stores.read_states.states.remove(&100);
            root.overlay_toast_action(id, super::ToastAction::Click, cx);
        });
        overlay_cx.run_until_parked();
        let mut unlocked_reqs = Vec::new();
        while let Some(req) = queue.try_recv() {
            unlocked_reqs.push(req);
        }
        root.read_with(overlay_cx, |root, _| {
            assert_eq!(
                root.stores.read_states.states.get(&100).map(|s| s.acked),
                Some(555),
                "unlocked text click should ack the message"
            );
            assert_eq!(
                root.channel,
                Some(100),
                "unlocked text click should select the notification's channel"
            );
        });
        assert!(
            unlocked_reqs.iter().any(|req| matches!(
                req,
                crate::net::Request::Ack {
                    channel: 100,
                    message: 555,
                    ..
                }
            )),
            "unlocked click should send Ack"
        );
        assert!(
            unlocked_reqs.iter().any(|req| matches!(
                req,
                crate::net::Request::FetchMessages { spec }
                    if spec.channel == 100
                        && spec.jump.as_ref().is_some_and(|jump| jump.message_id == Some(555))
            )),
            "unlocked click should jump to message 555"
        );
        assert!(
            main.update(overlay_cx, |_, window, _| window.is_window_active())
                .unwrap(),
            "unlocked click should bring the main window to the front"
        );
    });
}

#[test]
fn with_the_overlay_chat_a_text_or_now_playing_click_opens_the_chat_widget() {
    window_test(|app| {
        let (requests, mut queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        let main = app.add_window(|_, _| MainBlank);
        main.update(app, |_, window, cx| {
            super::super::memory_release::watch_window(&root, window, cx);
        })
        .unwrap();
        root.update(app, |root, cx| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": "10",
                        "name": "Guild",
                        "owner_id": "1",
                        "channels": [
                            {"id": "99", "type": 0, "name": "other"},
                            {"id": "100", "type": 0, "name": "general"}
                        ]
                    }],
                    "users": [{"id": "2", "username": "alice"}],
                    "private_channels": [
                        {"id": "300", "type": 1, "recipients": [{"id": "2", "username": "alice"}]}
                    ]
                }),
            );
            root.select(10, Some(99));
            root.overlay.chat_variant = Some(Some(1));
            // The default layout, whatever the tests running alongside left in the shared storage.
            root.overlay_change_layout(|layout| {
                layout.reset(&mut super::test_widget_ids());
                true
            });
            root.script_overlay(&["global", "on"], cx);
            root.script_overlay(&["game", "on"], cx);
            root.script_overlay(&["demo"], cx);
            root.overlay.shown = Some((
                dc_overlay::decision::Rect {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                },
                true,
            ));
            root.overlay.locked = true;
            let author = root.stores.users[&2].clone();
            root.overlay_text_notice(
                (100, Some(555)),
                &author,
                "alice".to_owned(),
                "hello there".to_owned(),
                None,
                cx,
            );
            cx.notify();
        });
        let shown = root.clone();
        let (_, overlay_cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        overlay_cx.simulate_resize(size(px(1280.), px(720.)));
        overlay_cx.update(|window, _| window.activate_window());
        overlay_cx.run_until_parked();
        while queue.try_recv().is_some() {}
        let composer_drawn = |cx: &mut gpui::VisualTestContext| {
            root.read_with(cx, |root, _| root.tip_anchors.borrow().contains_key("overlay-composer-box"))
        };
        assert!(!composer_drawn(overlay_cx), "locked, the Chat widget is not drawn");

        // A locked text click (module 847181 with `hasChat`): acked, the Chat widget opens the channel around the
        // message, the overlay unlocks, the toast goes and the composer takes the keyboard; the main window stays
        // behind the game.
        let id = root.read_with(overlay_cx, |root, _| root.overlay.notices.entries()[0].id);
        root.update(overlay_cx, |root, cx| {
            root.overlay_toast_action(id, super::ToastAction::Click, cx);
        });
        overlay_cx.run_until_parked();
        let mut requests_sent = Vec::new();
        while let Some(request) = queue.try_recv() {
            requests_sent.push(request);
        }
        root.read_with(overlay_cx, |root, _| {
            assert_eq!(
                root.stores.read_states.states.get(&100).map(|state| state.acked),
                Some(555),
                "the click acks the message"
            );
            assert_eq!(
                root.overlay.text_chat.selected(),
                Some(100),
                "the Chat widget opens the message's channel"
            );
            assert!(root.overlay_layout().is_enabled(dc_overlay::layout::TEXT_CHAT));
            assert!(!root.overlay.locked, "a locked click unlocks");
            assert!(
                !root.overlay.notices.entries().iter().any(|entry| entry.id == id),
                "the toast goes"
            );
            assert_eq!(root.overlay.chat_focus, None, "the next frame takes the focus request");
        });
        assert!(
            requests_sent.iter().any(|request| matches!(
                request,
                crate::net::Request::FetchMessages { spec }
                    if spec.channel == 100
                        && spec.jump.as_ref().is_some_and(|jump| jump.message_id == Some(555))
            )),
            "a channel not loaded yet loads around the message"
        );
        assert!(composer_drawn(overlay_cx), "the Chat widget draws its composer");
        let focused = overlay_cx.update(|window, cx| {
            gpui::Focusable::focus_handle(root.read(cx).composer.read(cx), cx).is_focused(window)
        });
        assert!(focused, "the composer takes the keyboard");
        assert!(
            !main
                .update(overlay_cx, |_, window, _| window.is_window_active())
                .unwrap(),
            "the main window stays behind the game"
        );

        // A Now Playing click: the DM with the friend opens in the Chat widget, the overlay unlocks, the toast goes.
        root.update(overlay_cx, |root, cx| {
            root.overlay.locked = true;
            root.overlay_now_playing_toast(2, "888", &serde_json::json!({"name": "Demo Game"}), true, cx);
        });
        let now_playing = root
            .read_with(overlay_cx, |root, _| {
                root.overlay
                    .notices
                    .entries()
                    .iter()
                    .find(|entry| entry.content.kind == super::ToastKind::NowPlaying)
                    .map(|entry| entry.id)
            })
            .expect("the Now Playing toast is listed");
        root.update(overlay_cx, |root, cx| {
            root.overlay_toast_action(now_playing, super::ToastAction::Click, cx);
        });
        overlay_cx.run_until_parked();
        root.read_with(overlay_cx, |root, _| {
            assert_eq!(
                root.overlay.text_chat.selected(),
                Some(300),
                "the DM opens in the Chat widget"
            );
            assert!(!root.overlay.locked, "a locked click unlocks");
            assert!(
                !root.overlay.notices.entries().iter().any(|entry| entry.id == now_playing),
                "the toast goes"
            );
        });
    });
}

/// Clicks a locked Now Playing notification for `user` with the overlay chat on; its id and the key of the
/// `POST /users/@me/channels` the click sent.
fn now_playing_click(
    root: &Entity<Root>,
    queue: &mut crate::net::RequestQueue,
    user: u64,
    cx: &mut gpui::VisualTestContext,
) -> (u64, String) {
    let notice = root.update(cx, |root, cx| {
        root.overlay.locked = true;
        root.overlay_now_playing_toast(user, "888", &serde_json::json!({"name": "Demo Game"}), true, cx);
        let notice = root
            .overlay
            .notices
            .entries()
            .iter()
            .find(|entry| entry.content.kind == super::ToastKind::NowPlaying)
            .map(|entry| entry.id)
            .expect("the Now Playing toast is listed");
        root.overlay_toast_action(notice, super::ToastAction::Click, cx);
        notice
    });
    cx.run_until_parked();
    let mut key = None;
    while let Some(request) = queue.try_recv() {
        if let crate::net::Request::Rest {
            key: Some(sent),
            route,
            ..
        } = request
            && route == "/users/@me/channels"
        {
            key = Some(sent);
        }
    }
    (notice, key.expect("the click asks for the DM"))
}

/// Module 847181 with `hasChat` awaits `D$` (DM_USER) before it unlocks and dismisses. `D$` (module 145567) gives null
/// for a DM it cannot get, and the click still ends then.
#[test]
fn a_now_playing_click_waits_for_the_dm_before_it_unlocks_and_dismisses() {
    window_test(|app| {
        let (requests, mut queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, cx| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"},
                    "users": [{"id": "2", "username": "alice"}, {"id": "3", "username": "bob"}]
                }),
            );
            root.overlay.chat_variant = Some(Some(1));
            root.script_overlay(&["global", "on"], cx);
            root.script_overlay(&["game", "on"], cx);
            root.script_overlay(&["demo"], cx);
            root.overlay.shown = Some((
                dc_overlay::decision::Rect {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                },
                true,
            ));
            cx.notify();
        });
        let shown = root.clone();
        let (_, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        cx.run_until_parked();
        while queue.try_recv().is_some() {}
        let listed = |cx: &mut gpui::VisualTestContext, notice: u64| {
            root.read_with(cx, |root, _| {
                root.overlay.notices.entries().iter().any(|entry| entry.id == notice)
            })
        };

        // No DM with alice yet: the click waits for it, the overlay locked and the toast up.
        let (notice, key) = now_playing_click(&root, &mut queue, 2, cx);
        root.read_with(cx, |root, _| {
            assert!(root.overlay.locked, "the overlay stays locked until the DM is there");
            assert_eq!(root.overlay.text_chat.selected(), None);
        });
        assert!(listed(cx, notice), "the toast stays until the DM is there");
        // The main window going elsewhere meanwhile does not take the click away.
        root.update(cx, |root, _| root.cancel_pending_dm_navigation());
        // The DM comes: it opens in the Chat widget, then the overlay unlocks and the toast goes.
        root.update(cx, |root, cx| {
            let report = serde_json::json!({
                "ok": true,
                "body": {"id": "300", "type": 1, "recipients": [{"id": "2", "username": "alice"}]}
            });
            assert!(root.friends_fetched(&key, &report, cx));
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.overlay.text_chat.selected(), Some(300), "the DM opens in the Chat widget");
            assert!(!root.overlay.locked, "then the overlay unlocks");
        });
        assert!(!listed(cx, notice), "and the toast goes");

        // bob refuses DMs: nothing opens, and once the answer is in the overlay unlocks and the toast goes.
        let (notice, key) = now_playing_click(&root, &mut queue, 3, cx);
        assert!(root.read_with(cx, |root, _| root.overlay.locked));
        assert!(listed(cx, notice));
        root.update(cx, |root, cx| {
            let report = serde_json::json!({"ok": false, "status": 403, "body": {"code": 50007}});
            assert!(root.friends_fetched(&key, &report, cx));
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.overlay.text_chat.selected(), Some(300), "no other chat opens");
            assert!(!root.overlay.locked, "the click still unlocks");
        });
        assert!(!listed(cx, notice), "and dismisses");
    });
}

/// The app's composer at the bottom of a main window 1000 wide.
struct MainComposer(Entity<Root>);

impl Render for MainComposer {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let composer = self
            .0
            .update(cx, |root, cx| root.composer_bar(cx).into_any_element());
        div()
            .w(px(1000.))
            .h(px(720.))
            .flex()
            .flex_col()
            .justify_end()
            .child(composer)
    }
}

/// The Chat widget draws the app's composer in the overlay window: each composer is measured on its own and condenses
/// by its own width. One shared measure made the narrow one and the wide one overwrite each other on every paint, so
/// both windows redrew every frame.
#[test]
fn the_overlay_chat_composer_is_measured_apart_from_the_apps() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, cx| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": "10",
                        "name": "Guild",
                        "owner_id": "1",
                        "channels": [{"id": "100", "type": 0, "name": "general"}]
                    }]
                }),
            );
            root.select(10, Some(100));
            root.overlay.chat_variant = Some(Some(1));
            root.overlay_change_layout(|layout| {
                layout.reset(&mut super::test_widget_ids());
                true
            });
            root.script_overlay(&["global", "on"], cx);
            root.script_overlay(&["game", "on"], cx);
            root.script_overlay(&["demo"], cx);
            root.overlay.shown = Some((
                dc_overlay::decision::Rect {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                },
                true,
            ));
            root.overlay.locked = false;
            root.overlay.show_widgets = true;
            root.overlay_chat_select(100, cx);
            // One line in the app's composer, several in the Chat widget's.
            root.composer.update(cx, |composer, _| {
                composer.set_text("a draft long enough to wrap in the narrow composer and not in the wide one")
            });
            cx.notify();
        });
        let main = root.clone();
        let (_, main_cx) = app.add_window_view(|_, cx| {
            cx.observe(&main, |_, _, cx| cx.notify()).detach();
            MainComposer(main)
        });
        main_cx.simulate_resize(size(px(1000.), px(720.)));
        main_cx.run_until_parked();
        let main_form = root.read_with(main_cx, |root, _| root.regions.composer_measured());
        assert!(main_form > 0., "the app's composer form is measured");
        let shown = root.clone();
        let (_, overlay_cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        overlay_cx.simulate_resize(size(px(1280.), px(720.)));
        overlay_cx.run_until_parked();
        let (main_box, overlay_box) = root.read_with(overlay_cx, |root, _| {
            let anchors = root.tip_anchors.borrow();
            let size = |key: &str| {
                anchors
                    .get(key)
                    .map(|bounds| (f32::from(bounds.size.width), f32::from(bounds.size.height)))
            };
            (size("composer-box"), size("overlay-composer-box"))
        });
        assert!(
            main_box.is_some_and(|(width, _)| width > 450.),
            "the app's composer keeps its own width: {main_box:?}"
        );
        assert!(
            overlay_box.is_some_and(|(width, _)| width <= 450.),
            "the Chat widget's composer is measured on its own: {overlay_box:?}"
        );
        assert!(
            overlay_box.zip(main_box).is_some_and(|(overlay, main)| overlay.1 > main.1),
            "the draft wraps in the Chat widget only: {overlay_box:?} {main_box:?}"
        );
        // The main view lays its composer region out at the app's form height: the taller form in the overlay
        // window does not move it (each would otherwise redraw the other).
        assert_eq!(
            root.read_with(overlay_cx, |root, _| root.regions.composer_measured()),
            main_form,
            "the Chat widget's composer leaves the app's composer region alone"
        );
    });
}

#[test]
fn activity_widget_handles_custom_status_local_fallback_alt_id_and_empty_frame() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));

        let fg = |pid: u32, hwnd: isize| dc_overlay::decision::Foreground {
            pid,
            hwnd,
            client: dc_overlay::decision::Rect {
                x: 0,
                y: 0,
                width: 1280,
                height: 720,
            },
            fullscreen: dc_overlay::decision::FullscreenType::BorderlessFullscreen,
            kind: dc_overlay::decision::WindowKind::Normal,
            root: hwnd,
        };
        let game = |pid: u32, id: Option<&str>, name: &str| dc_state::running_games::Game {
            pid: Some(pid),
            id: id.map(str::to_owned),
            name: Some(name.to_owned()),
            exe_path: format!("c:/games/{name}.exe"),
            ..Default::default()
        };

        root.update(app, |root, cx| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"}
                }),
            );
            root.overlay_change_layout(|layout| {
                layout.reset(&mut super::test_widget_ids());
                true
            });
            // Force chat experiment off so ACTIVITY is in the default layout.
            root.overlay.chat_variant = Some(None);
            root.overlay.locked = false;
            root.overlay.show_widgets = true;
            root.overlay.shown = Some((fg(42, 1).client, true));

            // Case 1: Custom status at raw index 0 + game at raw index 1.
            // Previously `visible_activities()` stripped custom status, shifting index 1 out of range.
            root.stores.dispatch(
                "PRESENCE_UPDATE",
                &serde_json::json!({
                    "user": { "id": "1" },
                    "status": "online",
                    "activities": [
                        { "type": 4, "name": "Custom Status", "state": "chilling" },
                        { "type": 0, "name": "Elden Ring", "application_id": "777", "details": "Limgrave" }
                    ]
                }),
            );
            root.overlay.demo = Some(super::Demo {
                foreground: fg(42, 1),
                game: game(42, Some("777"), "Elden Ring"),
            });
            root.overlay.focused = Some(fg(42, 1));
            cx.notify();
        });
        let shown = root.clone();
        let (_, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        cx.simulate_resize(size(px(1280.), px(720.)));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("overlay-activity-card").is_some(),
            "a custom status before the game must not shift or drop the game's card"
        );

        // Case 2: Invisible / activity sharing off (presence has no activities), fallback to unfiltered LocalActivityStore.
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "PRESENCE_UPDATE",
                &serde_json::json!({
                    "user": { "id": "1" },
                    "status": "invisible",
                    "activities": []
                }),
            );
            root.detect.local.update(
                1,
                Some(42),
                Some(serde_json::json!({
                    "type": 0,
                    "name": "Elden Ring",
                    "application_id": "777",
                    "details": "Caelid",
                    "flags": dc_overlay::nudge::FLAG_JOIN,
                    "party": {"id": "p1"}
                })),
                None,
            );
            // `_` of module 243612 reads `SelfPresenceStore` only: invisible, nothing is joinable.
            assert!(
                root.overlay_joinable_activity(Some("777")).is_none(),
                "the joinable activity must not come from the unfiltered local list"
            );
            cx.notify();
        });
        cx.refresh().unwrap();
        assert!(
            cx.debug_bounds("overlay-activity-card").is_some(),
            "while invisible the own card comes from the unfiltered local activity"
        );
        assert!(
            cx.debug_bounds("overlay-activity-invite").is_none(),
            "no Invite Friends while invisible"
        );

        // Case 3: Running game has id: None, RPC activity for PID provides altId ("888").
        root.update(cx, |root, cx| {
            root.overlay.demo = Some(super::Demo {
                foreground: fg(99, 2),
                game: game(99, None, "Indie Game"),
            });
            root.overlay.focused = Some(fg(99, 2));
            root.detect.local.update(
                2,
                Some(99),
                Some(serde_json::json!({
                    "type": 0,
                    "name": "Indie Game",
                    "application_id": "888"
                })),
                None,
            );
            assert_eq!(root.overlay_focused_gaming_id().as_deref(), Some("888"));
            assert!(
                root.overlay_activity_content(false, cx).is_some(),
                "RPC altId fallback should render when running game has no id"
            );

            // Case 4: Friend playing "888" whose user record is missing must not leave a lone divider.
            root.stores
                .relationships
                .insert(505, crate::ui::friends::RELATIONSHIP_FRIEND);
            root.stores.dispatch(
                "PRESENCE_UPDATE",
                &serde_json::json!({
                    "user": { "id": "505" },
                    "status": "online",
                    "activities": [
                        { "type": 0, "name": "Indie Game", "application_id": "888" }
                    ]
                }),
            );
            assert!(
                root.overlay_friends_playing("888", 12, false, cx).is_none(),
                "friends list with all missing user records must return None"
            );

            // A friend playing the game without an own activity: no content inventory here, so `tm` draws nothing.
            root.stores.users.insert(
                505,
                dc_state::User::from_value(&serde_json::json!({"id": "505", "username": "pal"}))
                    .unwrap(),
            );
            root.detect.local.clear();
            root.overlay.demo = Some(super::Demo {
                foreground: fg(99, 2),
                game: game(99, Some("888"), "Indie Game"),
            });
            assert_eq!(root.overlay_focused_gaming_id().as_deref(), Some("888"));
            assert!(
                root.overlay_friends_playing("888", 12, false, cx).is_some(),
                "the friend now has a row"
            );
            assert!(
                root.overlay_activity_content(false, cx).is_none(),
                "friends alone do not open the widget without the own activity"
            );

            // Case 5: Unlocked with no own activity and no friends still renders the 320x100 ACTIVITY dashed frame.
            root.detect.local.clear();
            root.overlay.demo = Some(super::Demo {
                foreground: fg(100, 3),
                game: game(100, Some("999"), "Empty Game"),
            });
            root.overlay.focused = Some(fg(100, 3));
            assert!(root.overlay_activity_content(false, cx).is_none());
            cx.notify();
        });
        cx.refresh().unwrap();
        assert!(
            cx.debug_bounds("overlay-activity-widget").is_none(),
            "empty activity widget should not render inner card"
        );
        let frame = cx
            .debug_bounds("overlay-widget-ACTIVITY")
            .expect("unlocked empty ACTIVITY widget should still render its 320x100 dashed frame");
        assert!(
            f32::from(frame.size.width) >= 320. && f32::from(frame.size.height) >= 100.,
            "ACTIVITY empty frame should be at least 320x100, got {:?}",
            frame.size
        );
    });
}

fn text_notice(root: &mut Root, message: u64, body: &str, cx: &mut gpui::Context<Root>) -> u64 {
    let author = root.stores.users[&2].clone();
    root.overlay_text_notice(
        (100, Some(message)),
        &author,
        "Alice".to_owned(),
        body.to_owned(),
        None,
        cx,
    );
    cx.notify();
    root.overlay.notices.entries()[0].id
}

fn settle_springs(root: &mut Root) {
    let now = root.overlay_now();
    for spring in root.overlay.springs.values_mut() {
        spring.snap(spring.target(), now);
    }
}

#[test]
fn text_notifications_stack_leave_and_press_as_module_57019_and_376113() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        let first = root.update(app, |root, cx| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": "10",
                        "name": "Guild",
                        "channels": [{"id": "100", "type": 0, "name": "general"}]
                    }],
                    "users": [{"id": "2", "username": "alice", "global_name": "Alice"}]
                }),
            );
            root.overlay_change_layout(|layout| {
                layout.reset(&mut super::test_widget_ids());
                true
            });
            root.overlay.locked = true;
            root.overlay.shown = Some((
                dc_overlay::decision::Rect {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                },
                true,
            ));
            text_notice(root, 501, "the first message", cx)
        });
        let shown = root.clone();
        let (_, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        cx.simulate_resize(size(px(1280.), px(720.)));
        cx.run_until_parked();
        cx.refresh().unwrap();
        root.update(cx, |root, _| settle_springs(root));
        cx.refresh().unwrap();
        let card = |cx: &mut gpui::VisualTestContext, kind: &str, id: u64| {
            let key: &'static str = Box::leak(format!("overlay-toast-{kind}-{id}").into_boxed_str());
            cx.debug_bounds(key)
                .unwrap_or_else(|| panic!("{key} is not drawn"))
        };
        let first_height = root.read_with(cx, |root, _| root.overlay.toasts_drawn[0].height);
        assert!(first_height > 40., "the first toast is measured: {first_height}");
        // The card is the measured container inside its 1 px border.
        assert_eq!(f32::from(card(cx, "card", first).size.height), first_height + 2.);

        // A new one in front is not measured on its first frame: it takes no place yet, so the first keeps its place,
        // its height and its width instead of collapsing behind it.
        let second = root.update(cx, |root, cx| {
            text_notice(root, 502, "a second message arriving in front", cx)
        });
        cx.refresh().unwrap();
        root.read_with(cx, |root, _| {
            let drawn: Vec<(u64, usize)> = root
                .overlay
                .toasts_drawn
                .iter()
                .map(|toast| (toast.id, toast.place))
                .collect();
            assert_eq!(drawn, vec![(first, 0)]);
        });
        let kept = card(cx, "card", first).size;
        assert_eq!(f32::from(kept.height), first_height + 2.);
        assert_eq!(f32::from(kept.width), 300.);

        // Measured, the new one is in front: the first one's content fades and its height springs to the front one's.
        cx.refresh().unwrap();
        let second_height = root.read_with(cx, |root, _| {
            let front = &root.overlay.toasts_drawn[0];
            assert_eq!((front.id, front.place), (second, 0));
            assert_eq!(root.overlay_spring_target((first, 3)), Some(0.));
            assert_eq!(root.overlay_spring_target((first, 4)), Some(front.height));
            front.height
        });
        root.update(cx, |root, _| settle_springs(root));
        cx.refresh().unwrap();
        // Stacked at 92.5 %, scaled when painted: laid out at the full width and the front one's height.
        let stacked = card(cx, "card", first).size;
        assert_eq!(f32::from(stacked.height), second_height + 2.);
        assert_eq!(f32::from(stacked.width), 300.);

        // The stacked one leaves with its content hidden at the front one's height (only opacity, scale and transform
        // move).
        root.update(cx, |root, cx| {
            let now = root.overlay_now();
            root.overlay
                .notices
                .update_status(first, dc_overlay::notify::Status::Dismissed, now);
            cx.notify();
        });
        cx.refresh().unwrap();
        root.read_with(cx, |root, _| {
            assert_eq!(root.overlay_spring_target((first, 3)), Some(0.));
            assert_eq!(root.overlay_spring_target((first, 4)), Some(second_height));
            assert_eq!(root.overlay_spring_target((first, 0)), Some(0.));
        });
        assert_eq!(
            f32::from(card(cx, "leaving", first).size.height),
            second_height + 2.
        );

        // Any card's click springs it to 0.975; at its first rest it heads back to 1 and the override goes 300 ms
        // later.
        root.update(cx, |root, cx| {
            root.overlay_toast_card_click(second, None, cx);
            assert!(root.overlay.toast_press.contains_key(&second));
            let start = root.overlay_now();
            root.overlay_toast_press_start(second, start);
            let dipped = root.overlay_toast_press_scale(second, start + 60.).unwrap();
            assert!(dipped < 0.99, "the press dips: {dipped}");
            let mut at = start + 60.;
            let rested = loop {
                at += 4.;
                let scale = root.overlay_toast_press_scale(second, at).unwrap();
                if root.overlay.toast_press[&second].clear_at.is_some() {
                    break scale;
                }
                assert!(at < start + 5000., "the press spring never rests");
            };
            assert!((rested - 0.975).abs() < 0.005, "it rests at 0.975: {rested}");
            assert!(root.overlay_toast_press_scale(second, at + 299.).is_some());
            assert!(root.overlay_toast_press_scale(second, at + 300.).is_none());
        });

        // Unlocked, the pointer over the front card hovers it (the dismiss button and the doubled body lines).
        root.update(cx, |root, cx| {
            root.overlay.locked = false;
            cx.notify();
        });
        cx.refresh().unwrap();
        root.update(cx, |root, _| settle_springs(root));
        cx.refresh().unwrap();
        let front = card(cx, "card", second);
        cx.simulate_mouse_move(front.center(), None, Modifiers::none());
        cx.run_until_parked();
        cx.refresh().unwrap();
        root.read_with(cx, |root, _| {
            assert_eq!(root.overlay.toast_hovered, Some(second), "the front card is hovered");
        });
        // The hovered card shows its dismiss button 8 px past its top right corner, and the button takes the click:
        // the card goes without the card's own click, which would open the message's channel.
        let corner = point(front.right() - px(4.), front.top() + px(4.));
        cx.simulate_click(corner, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_ne!(root.channel, Some(100), "the click went to the card, not to its dismiss button");
            assert!(
                !root.overlay.notices.entries().iter().any(|entry| entry.id == second),
                "the dismiss button of the hovered card dismisses it"
            );
        });
    });
}

/// Only the "Saving clip" toast plays the clip animation, and not under reduced motion.
#[test]
fn a_saved_clip_plays_its_animation_and_a_failed_one_does_not() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        let icon = |app: &mut gpui::TestAppContext, key: &str| {
            root.update(app, |root, cx| {
                let game = dc_overlay::decision::Rect { x: 0, y: 0, width: 1280, height: 720 };
                root.overlay.shown = Some((game, true));
                root.overlay_clip_notice(key, cx);
                let newest = root.overlay.notices.entries().iter().max_by_key(|entry| entry.id);
                newest.and_then(|entry| entry.content.icon.clone()).unwrap()
            })
        };
        crate::ui::motion::force_reduced(Some(false));
        crate::ui::motion::begin_frame(false);
        assert_eq!(icon(app, "NBMK9m"), CLIP_MARK);
        assert_eq!(icon(app, "1ZbZuh"), "icon:overlay_clips");
        crate::ui::motion::force_reduced(Some(true));
        crate::ui::motion::begin_frame(false);
        assert_eq!(icon(app, "NBMK9m"), "icon:overlay_clips");

        // Of several toasts only the card in front starts its animation.
        crate::ui::motion::force_reduced(Some(false));
        crate::ui::motion::begin_frame(false);
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, cx| {
            root.overlay_change_layout(|layout| {
                layout.reset(&mut super::test_widget_ids());
                true
            });
            root.overlay.locked = true;
            let game = dc_overlay::decision::Rect { x: 0, y: 0, width: 1280, height: 720 };
            root.overlay.shown = Some((game, true));
            root.overlay_clip_notice("NBMK9m", cx);
            root.overlay_clip_notice("NBMK9m", cx);
        });
        let shown = root.clone();
        let (_, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        cx.simulate_resize(size(px(1280.), px(720.)));
        cx.run_until_parked();
        cx.refresh().unwrap();
        root.update(cx, |root, _| settle_springs(root));
        cx.refresh().unwrap();
        root.read_with(cx, |root, _| {
            let listed = root.overlay.notices.visible(true);
            assert_eq!(listed.len(), 2);
            let front = listed[0].1.id;
            assert_eq!(root.overlay.clip_marks.keys().collect::<Vec<_>>(), [&front]);
            assert!(root.overlay.animating, "frames come while it plays");
        });
        crate::ui::motion::force_reduced(None);
        crate::ui::motion::begin_frame(false);
    });
}

/// Under reduced motion a click does not press the card: its spring would only snap, and the overlay would draw the
/// same frame again until the override went 300 ms later.
#[test]
fn under_reduced_motion_a_toast_click_draws_no_press() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        let toast = root.update(app, |root, cx| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": "10",
                        "name": "Guild",
                        "channels": [{"id": "100", "type": 0, "name": "general"}]
                    }],
                    "users": [{"id": "2", "username": "alice", "global_name": "Alice"}]
                }),
            );
            root.overlay_change_layout(|layout| {
                layout.reset(&mut super::test_widget_ids());
                true
            });
            root.overlay.locked = true;
            root.overlay.shown = Some((
                dc_overlay::decision::Rect {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                },
                true,
            ));
            text_notice(root, 501, "a message", cx)
        });
        let shown = root.clone();
        let (_, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        cx.simulate_resize(size(px(1280.), px(720.)));
        cx.run_until_parked();
        cx.refresh().unwrap();
        root.update(cx, |root, _| settle_springs(root));
        cx.refresh().unwrap();
        assert!(
            !root.read_with(cx, |root, _| root.overlay.animating),
            "nothing moves once the toast is in"
        );

        crate::ui::motion::force_reduced(Some(true));
        crate::ui::motion::begin_frame(false);
        root.update(cx, |root, cx| root.overlay_toast_card_click(toast, None, cx));
        cx.refresh().unwrap();
        root.read_with(cx, |root, _| {
            assert!(root.overlay.toast_press.is_empty(), "the click presses nothing");
            assert!(!root.overlay.animating, "and asks for no frame after this one");
        });
        crate::ui::motion::force_reduced(None);
        crate::ui::motion::begin_frame(false);
    });
}

#[test]
fn the_text_toast_body_is_the_message_markup() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, _| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": "10",
                        "name": "Guild",
                        "channels": [{"id": "100", "type": 0, "name": "general"}]
                    }],
                    "users": [{"id": "2", "username": "alice", "global_name": "Alice"}]
                }),
            );
            let message = serde_json::json!({
                "id": "501",
                "channel_id": "100",
                "guild_id": "10",
                "type": 0,
                "content": "**bold** *ital* ~~strike~~ __under__ `code` ||secret|| <@2> [site](https://a.example) https://discord.com"
            });
            let body = root
                .notification_toast_markdown(100, &message)
                .expect("a message with content has a markup body");
            let styled = |test: fn(&super::ToastSpanStyle) -> bool, text: &str| {
                body.spans
                    .iter()
                    .any(|(range, style)| test(style) && &body.text[range.clone()] == text)
            };
            assert!(styled(|style| style.bold, "bold"));
            assert!(styled(|style| style.italic, "ital"));
            assert!(styled(|style| style.strike, "strike"));
            assert!(styled(|style| style.underline, "under"));
            assert!(styled(|style| style.code, "code"));
            assert!(styled(|style| style.spoiler, "secret"));
            assert!(styled(|style| style.mention, "@Alice"), "{}", body.text);
            assert!(styled(|style| style.link, "https://discord.com"));
            // No `allowLinks`: a masked link stays as written.
            assert!(body.text.contains("[site]"), "{}", body.text);
            // A message of another type with content still shows its content as markup.
            let pinned = serde_json::json!({"id": "502", "channel_id": "100", "type": 7, "content": "*hi*"});
            assert!(root.notification_toast_markdown(100, &pinned).is_some());
            let empty = serde_json::json!({"id": "503", "channel_id": "100", "type": 0, "content": ""});
            assert!(root.notification_toast_markdown(100, &empty).is_none());
        });
    });
}

/// What the overlay keeps per toast, per invite button and per friend's game goes once nothing reads it: a toast's
/// measure once it has left, a sent invite once its button is not drawn (`useState` of module 907357 `ts`), and a Now
/// Playing time once it is older than the 30 minutes `ev` (module 348639) holds back for.
#[test]
fn the_overlay_keeps_nothing_for_toasts_invites_and_games_that_are_gone() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        let toast = root.update(app, |root, cx| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": "10",
                        "name": "Guild",
                        "channels": [{"id": "100", "type": 0, "name": "general"}]
                    }],
                    "users": [{"id": "2", "username": "alice", "global_name": "Alice"}],
                    "relationships": [{"id": "2", "type": 1}]
                }),
            );
            root.stores.dispatch(
                "PRESENCE_UPDATE",
                &serde_json::json!({
                    "user": {"id": "2"},
                    "status": "online",
                    "activities": [{"name": "Game", "type": 0, "application_id": "77"}],
                }),
            );
            // The own activity on the same game: the Activity widget opens with it (module 243612).
            root.stores.dispatch(
                "PRESENCE_UPDATE",
                &serde_json::json!({
                    "user": {"id": "1"},
                    "status": "online",
                    "activities": [{"name": "Game", "type": 0, "application_id": "77"}],
                }),
            );
            root.overlay_change_layout(|layout| {
                layout.reset(&mut super::test_widget_ids());
                true
            });
            // The chat experiment off, so ACTIVITY is in the default layout.
            root.overlay.chat_variant = Some(None);
            root.script_overlay(&["global", "on"], cx);
            root.script_overlay(&["game", "on"], cx);
            root.script_overlay(&["demo"], cx);
            // The game in focus is the one the friend and this account play.
            root.overlay.demo.as_mut().expect("the demo game").game.id = Some("77".to_owned());
            root.overlay.locked = true;
            root.overlay.shown = Some((
                dc_overlay::decision::Rect {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                },
                true,
            ));
            text_notice(root, 501, "a message", cx)
        });
        let shown = root.clone();
        let (_, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host(shown)
        });
        cx.simulate_resize(size(px(1280.), px(720.)));
        cx.run_until_parked();
        cx.refresh().unwrap();
        let key = format!("toast-{toast}");
        let measured = |cx: &mut gpui::VisualTestContext| {
            root.read_with(cx, |root, _| root.overlay.bounds.borrow().contains_key(&key))
        };
        assert!(measured(cx), "the toast is measured");

        // Dismissed, it leaves; its measure stays while it leaves and goes when it is gone.
        root.update(cx, |root, cx| {
            let now = root.overlay_now();
            root.overlay
                .notices
                .update_status(toast, dc_overlay::notify::Status::Dismissed, now);
            cx.notify();
        });
        cx.refresh().unwrap();
        assert!(measured(cx), "the leaving toast keeps its measure");
        root.update(cx, |root, cx| {
            for (_, since) in &mut root.overlay.leaving {
                *since -= dc_overlay::notify::LEAVE_MS;
            }
            cx.notify();
        });
        cx.refresh().unwrap();
        assert!(root.read_with(cx, |root, _| root.overlay.leaving.is_empty()));
        assert!(!measured(cx), "a toast that has left keeps no measure");

        // An invite sent from a friend's row stays while the row is drawn, and goes the frame after it is not.
        // Unlocked with the own activity on the friend's game, the Activity widget draws the row.
        root.update(cx, |root, cx| {
            root.overlay.locked = false;
            root.overlay.show_widgets = true;
            cx.notify();
        });
        cx.refresh().unwrap();
        let invite = cx
            .debug_bounds("overlay-invite-2")
            .expect("the Activity widget draws the friend's invite button");
        cx.simulate_click(invite.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(
            root.read_with(cx, |root, _| root.overlay.activity_invite_sent.contains_key(&2)),
            "the click sends the invite"
        );
        root.update(cx, |_, cx| cx.notify());
        cx.refresh().unwrap();
        assert!(
            root.read_with(cx, |root, _| root.overlay.activity_invite_sent.contains_key(&2)),
            "the invite drawn in the last frame is kept"
        );
        // The friend stops playing: no row draws the button, and the frame after one without it forgets the invite.
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "PRESENCE_UPDATE",
                &serde_json::json!({"user": {"id": "2"}, "status": "online", "activities": []}),
            );
            cx.notify();
        });
        cx.refresh().unwrap();
        assert!(cx.debug_bounds("overlay-invite-2").is_none(), "the button is gone");
        cx.refresh().unwrap();
        assert!(
            root.read_with(cx, |root, _| root.overlay.activity_invite_sent.is_empty()),
            "the invite whose button is gone is forgotten"
        );

        // A Now Playing time past the 30 minutes goes at the next look; a recent one stays and still holds back.
        root.update(cx, |root, cx| {
            // Back to the made-up game, which has no id.
            root.overlay.demo.as_mut().expect("the demo game").game.id = None;
            let now = chrono::Utc::now().timestamp_millis() as f64;
            let resend = dc_overlay::nudge::NOW_PLAYING_RESEND_MS;
            root.overlay
                .now_playing_sent
                .insert(("old".to_owned(), 3), now - resend - 60_000.);
            root.overlay
                .now_playing_sent
                .insert(("recent".to_owned(), 4), now - 60_000.);
            root.overlay_now_playing(cx);
            let kept: Vec<&(String, dc_state::Id)> = root.overlay.now_playing_sent.keys().collect();
            assert_eq!(kept, vec![&("recent".to_owned(), 4)]);
        });
    });
}

/// The layout is read from the storage once per change: the frames in between share it, and a write is seen.
#[test]
fn the_layout_is_read_again_only_after_the_storage_changes() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, _| {
            root.overlay_change_layout(|layout| {
                layout.reset(&mut super::test_widget_ids());
                true
            });
            let store = dc_overlay::layout::STORE;
            let generation = crate::storage::generation(store);
            let first = root.overlay_layout();
            let again = root.overlay_layout();
            // Tests running alongside share the storage: only a layout nobody wrote in between is the same read.
            if crate::storage::generation(store) == generation {
                assert!(std::rc::Rc::ptr_eq(&first, &again), "an unchanged layout is not read again");
            }
            // A key no reader looks at, so the tests running alongside see the same layout.
            let mut marked = first.to_json();
            marked["layoutCacheTest"] = serde_json::Value::from(crate::storage::generation(store));
            crate::storage::set(store, marked);
            let read = root.overlay_layout();
            assert!(!std::rc::Rc::ptr_eq(&first, &read), "a layout written to the storage is read again");
        });
    });
}

/// The Go Live button over a game: the window asking what to share is drawn over the game, not in the app behind it.
#[cfg(windows)]
#[test]
fn the_overlays_go_live_button_asks_over_the_game() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
        let press = |root: &Entity<Root>, cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                root.update(cx, |root, cx| {
                    root.overlay_quick_pressed("overlay-quick-go-live", window, cx);
                });
            });
        };
        root.update(cx, |root, _| {
            root.stores.dispatch(
                "READY",
                &serde_json::json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": "10",
                        "properties": {"name": "Guild", "owner_id": "1"},
                        "roles": [{"id": "10", "name": "@everyone", "permissions": "0"}],
                        "channels": [{"id": "100", "type": 2, "name": "voice", "position": 0}],
                        "members": [{"user": {"id": "1", "username": "me"}, "roles": []}]
                    }]
                }),
            );
            root.fake_guild_call(10, 100);
            root.overlay.locked = false;
        });
        press(&root, cx);
        root.update(cx, |root, cx| {
            assert!(root.overlay.modals && root.go_live.is_some());
            root.overlay.modals = false;
            root.close_go_live(cx);
            root.clips.engine.test_game = true;
            root.clips.engine.game = Some(crate::clips_capture::Game {
                pid: 7,
                window: 1,
                name: "Game".to_owned(),
                application_id: None,
            });
        });
        press(&root, cx);
        root.read_with(cx, |root, _| {
            assert!(!root.overlay.modals, "a running game is shared without a question");
            assert!(root.go_live.as_ref().is_some_and(|state| state.game.is_some()));
        });
        // This account has no voice session here, so the share cannot start: the question comes after all.
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.overlay.modals);
            assert!(root.go_live.as_ref().is_some_and(|state| state.game.is_none()));
        });
    });
}
