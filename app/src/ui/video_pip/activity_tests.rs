//! The running activity's floating window: the drag that moves the page with it, its size, its header's buttons, and
//! what takes the page off the screen.
use super::super::activity_host::{PIP_ANCHOR, STAGE_ANCHOR};
use super::super::activity_host::call_tests::{VOICE, enter, root, with_stack};
use super::super::voice_alerts::VoiceAlert;
use super::super::{Root, motion};
use super::{Corner, PipWindowKind, WIDTH, activity_height};
use gpui::{
    AppContext as _, Entity, Modifiers, MouseButton, Point, TestAppContext, VisualTestContext,
    point, px, size,
};

/// `call_tests::root`'s window.
const MAX: (f32, f32) = (1400., 1200.);

/// In a voice call with the activity running and another channel on screen, the window at the bottom right.
fn floating(app: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
    let (root, cx) = root(app);
    root.update(cx, |root, cx| {
        root.video_pip.place.set(Some((Corner::BottomRight, [WIDTH; 2])));
        enter(root, 500, VOICE, cx);
        root.script_activity_demo("", cx);
        // An address draws the page's box. Without an account no page is made for it.
        root.activities.running.as_mut().unwrap().url = Some("data:,".to_owned());
        root.stores.current_user = None;
        root.select(500, Some(501));
    });
    settle(cx, &root);
    (root, cx)
}

/// The same with an activity that takes the pointer in the window (`SET_CONFIG {use_interactive_pip: true}`).
fn floating_interactive(app: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
    let (root, cx) = floating(app);
    root.update(cx, |root, _| {
        root.activities.running.as_mut().unwrap().interactive_pip = true;
    });
    settle(cx, &root);
    (root, cx)
}

/// Runs the frames until every transition has ended.
fn settle(cx: &mut VisualTestContext, root: &Entity<Root>) {
    for _ in 0..4 {
        frame(cx, root, 1000.);
    }
}

fn frame(cx: &mut VisualTestContext, root: &Entity<Root>, ms: f64) {
    motion::freeze(Some(motion::now() + ms));
    crate::parity::clear();
    root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

/// The window as the last frame drew it.
fn card() -> Option<[f32; 4]> {
    crate::parity::snapshot()
        .into_iter()
        .find(|(name, _)| name == "activity-pip")
        .map(|(_, bounds)| bounds)
}

/// Where the last frame's paint sent the page, in the app's pixels: its box, and the part of it that shows.
fn page(cx: &mut VisualTestContext, root: &Entity<Root>) -> Option<([f32; 4], [f32; 4])> {
    let scale = cx.update(|window, _| window.scale_factor());
    let logical = |area: dc_webhost::Area| {
        [area.x, area.y, area.width, area.height].map(|value| value / scale)
    };
    root.read_with(cx, |root, _| {
        let place = root.web_frames.painted.borrow().last_place(PIP_ANCHOR)?;
        Some((logical(place.frame), logical(place.shown?)))
    })
}

fn center(cx: &mut VisualTestContext, id: &'static str) -> Point<gpui::Pixels> {
    cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")).center()
}

/// Module 449571: a page that did not ask for the pointer gets none of it. The window moves from anywhere on it, and a
/// double click goes to the activity's channel.
#[test]
fn a_press_on_the_page_drags_the_window_and_a_double_click_goes_to_the_channel() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating(&mut app);
        assert!(!root.read_with(cx, |root, _| root.activity_pip_interactive()));
        let whole = [1000., 888., 320., 180.];
        assert_eq!(card(), Some(whole));
        assert_eq!(page(cx, &root), Some((whole, whole)), "over all of the window");

        // From the middle of the page to the upper left, and let go there.
        let press = point(px(1160.), px(978.));
        let end = point(px(300.), px(200.));
        cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        settle(cx, &root);
        assert_eq!(card(), Some([140., 110., 320., 180.]));
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        settle(cx, &root);
        assert_eq!(card(), Some([80., 80., 320., 180.]));
        root.read_with(cx, |root, _| assert_eq!(root.channel, Some(501), "still elsewhere"));

        let middle = point(px(240.), px(170.));
        cx.simulate_click(middle, Modifiers::none());
        settle(cx, &root);
        assert!(card().is_some(), "one click does nothing");
        cx.simulate_event(gpui::MouseDownEvent {
            position: middle,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        cx.simulate_event(gpui::MouseUpEvent {
            position: middle,
            button: MouseButton::Left,
            modifiers: Modifiers::none(),
            click_count: 2,
        });
        settle(cx, &root);
        assert_eq!(card(), None, "back in the call");
        root.read_with(cx, |root, _| assert!(root.activity_stage_focused()));
    });
}

/// The controls show while the pointer moves over the window. The page's box is the whole window all the while: its edges
/// turn see-through for them.
#[test]
fn the_controls_come_with_the_pointer_and_go_with_it() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating(&mut app);
        let whole = [1000., 888., 320., 180.];
        let covered = |cx: &mut VisualTestContext| {
            root.read_with(cx, |root, _| root.activity_pip_covered())
        };
        assert!(cx.debug_bounds("activity-pip-leave").is_none());
        assert!(!covered(cx));
        cx.simulate_mouse_move(point(px(1160.), px(978.)), None, Modifiers::none());
        for ms in [0., 50., 100., 1000.] {
            frame(cx, &root, ms);
            assert_eq!(page(cx, &root), Some((whole, whole)));
            assert!(covered(cx));
        }
        for (id, y) in [("activity-pip-title", 908.), ("activity-pip-leave", 1048.)] {
            assert_eq!(f32::from(center(cx, id).y), y, "{id}");
        }
        // The controls are under the page's window: nothing of theirs counts as a layer over it.
        cx.update(|window, cx| {
            let root = root.read(cx);
            root.web_frames.painted.borrow_mut().test_layers(window);
            assert!(root.web_surface_shown(PIP_ANCHOR));
        });
        cx.simulate_mouse_move(point(px(500.), px(300.)), None, Modifiers::none());
        for ms in [0., 50., 100., 1000.] {
            frame(cx, &root, ms);
            assert_eq!(page(cx, &root), Some((whole, whole)));
        }
        assert!(!covered(cx));

        cx.simulate_mouse_move(point(px(1160.), px(978.)), None, Modifiers::none());
        settle(cx, &root);
        let leave = center(cx, "activity-pip-leave");
        cx.simulate_click(leave, Modifiers::none());
        settle(cx, &root);
        assert_eq!(card(), None);
        root.read_with(cx, |root, _| assert!(root.activities.running.is_none()));
    });
}

/// The bottom left of the window (`gE` and `Mp` of module 56129): the camera and the number of people in the call the
/// activity runs in, avatars for an activity of a channel without one.
#[test]
fn the_bottom_shows_who_is_in_the_activity() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating(&mut app);
        let show = |cx: &mut VisualTestContext| {
            for x in [1160., 1170.] {
                cx.simulate_mouse_move(point(px(x), px(978.)), None, Modifiers::none());
            }
            settle(cx, &root);
        };
        root.update(cx, |root, _| {
            root.activities.running.as_mut().unwrap().instance.participants = Vec::new();
        });
        show(cx);
        assert!(cx.debug_bounds("activity-pip-users").is_none(), "nobody known");

        root.update(cx, |root, _| {
            let running = root.activities.running.as_mut().unwrap();
            // One person on two devices is one person.
            running.instance.participants = ["71", "72", "72"]
                .map(|id| crate::ui::activity_launch::Participant {
                    user_id: id.to_owned(),
                    session_id: String::new(),
                })
                .into();
            for id in [71, 72] {
                let user = dc_state::User {
                    id,
                    username: format!("user{id}"),
                    ..Default::default()
                };
                root.stores.users.insert(id, user);
            }
        });
        show(cx);
        let camera = cx.debug_bounds("activity-pip-camera").expect("the camera button");
        let users = cx.debug_bounds("activity-pip-users").expect("the number of people");
        let leave = cx.debug_bounds("activity-pip-leave").expect("Leave Activity");
        assert_eq!(f32::from(camera.left()), 1008.);
        assert_eq!(f32::from(users.left() - camera.right()), 16.);
        assert_eq!(f32::from(leave.right()), 1312.);
        assert_eq!(camera.center().y, leave.center().y);
        assert!(cx.debug_bounds("activity-pip-avatars").is_none());

        root.update(cx, |root, _| root.call = None);
        show(cx);
        assert!(cx.debug_bounds("activity-pip-camera").is_none());
        assert!(cx.debug_bounds("activity-pip-users").is_none());
        assert!(cx.debug_bounds("activity-pip-avatars").is_some());
    });
}

/// A page that has the keyboard reports the app's shortcuts: they act in the main window as if pressed there.
#[test]
fn a_shortcut_pressed_in_the_page_acts_in_the_app() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating_interactive(&mut app);
        cx.update(|window, cx| crate::ui::memory_release::watch_window(&root, window, cx));
        let press = |cx: &mut VisualTestContext, key: &str, alt: bool| {
            let press = dc_webhost::KeyPress {
                platform: !alt && cfg!(target_os = "macos"),
                ctrl: !alt && !cfg!(target_os = "macos"),
                alt,
                shift: false,
                key: key.to_owned(),
            };
            root.update(cx, |root, cx| root.activity_shortcut(press, cx));
            settle(cx, &root);
        };
        press(cx, "k", false);
        root.read_with(cx, |root, _| assert!(root.quick_switcher.is_some()));
        press(cx, "k", false);
        root.read_with(cx, |root, _| assert!(root.quick_switcher.is_none()));
        // The next conversation.
        root.update(cx, |root, _| root.select_home(Some(600)));
        settle(cx, &root);
        root.read_with(cx, |root, _| assert_eq!(root.channel, Some(600)));
        press(cx, "down", true);
        root.read_with(cx, |root, _| assert_ne!(root.channel, Some(600)));
    });
}

/// The mouse's back and forward buttons over the page walk the app's history, not the page's.
#[test]
fn the_back_button_over_the_page_goes_back_in_the_app() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating_interactive(&mut app);
        cx.update(|window, cx| crate::ui::memory_release::watch_window(&root, window, cx));
        root.update(cx, |root, _| root.select_home(Some(600)));
        settle(cx, &root);
        let mut step = |back: bool| {
            root.update(cx, |root, cx| root.activity_history(back, cx));
            settle(cx, &root);
            root.read_with(cx, |root, _| root.channel)
        };
        assert_eq!(step(true), Some(501));
        assert_eq!(step(false), Some(600));
        // Nowhere to go: it stays.
        assert_eq!(step(false), Some(600));
    });
}

#[test]
fn the_page_moves_with_the_window_and_docks_with_it() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating_interactive(&mut app);
        assert_eq!(card(), Some([1000., 888., 320., 180.]));
        let whole = [1000., 900., 320., 168.];
        assert_eq!(page(cx, &root), Some((whole, whole)), "under the 12px strip");

        let press = point(px(1100.), px(894.));
        cx.simulate_mouse_down(press, MouseButton::Left, Modifiers::none());
        // Two pixels are no drag.
        cx.simulate_mouse_move(
            press + point(px(2.), px(0.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        settle(cx, &root);
        assert_eq!(card(), Some([1000., 888., 320., 180.]));

        // Every frame of the drag has the page where the window is, whole, on its way and at the pointer.
        for (dx, dy) in [(-200., -100.), (-500., -400.), (-800., -700.)] {
            cx.simulate_mouse_move(
                press + point(px(dx), px(dy)),
                MouseButton::Left,
                Modifiers::none(),
            );
            for ms in [8., 16., 1000., 1000., 1000.] {
                frame(cx, &root, ms);
                let [x, y, width, height] = card().expect("the window goes on showing");
                let (frame, shown) = page(cx, &root).expect("the page goes on showing");
                let expected = [x, y + 12., width, height - 12.];
                for (seen, expected) in frame.into_iter().chain(shown).zip(expected.repeat(2)) {
                    assert!((seen - expected).abs() < 0.6, "{frame:?} {shown:?} {expected:?}");
                }
            }
            let [x, y, ..] = card().unwrap();
            assert!((x - 1000. - dx).abs() < 1. && (y - 888. - dy).abs() < 1., "{x} {y}");
            // Nothing the drag draws counts as a layer over the page.
            cx.update(|window, cx| {
                let root = root.read(cx);
                root.web_frames.painted.borrow_mut().test_layers(window);
                assert!(root.web_surface_shown(PIP_ANCHOR));
            });
        }

        // The open header stays in the app's window at its top.
        let top = point(px(300.), px(1.));
        cx.simulate_mouse_move(top, MouseButton::Left, Modifiers::none());
        settle(cx, &root);
        assert_eq!(card().unwrap()[1], 28.);

        // Held still, then let go in the upper left quarter.
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.simulate_mouse_move(top, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(top, MouseButton::Left, Modifiers::none());
        settle(cx, &root);
        assert_eq!(card(), Some([80., 80., 320., 180.]));
        assert_eq!(page(cx, &root).unwrap().0, [80., 92., 320., 168.]);
        root.read_with(cx, |root, _| {
            assert_eq!(root.pip_place(PipWindowKind::Activity).0, Corner::TopLeft);
            assert_eq!(root.pip_place(PipWindowKind::Video).0, Corner::TopLeft);
        });
    });
}

#[test]
fn the_window_resizes_between_the_widths_of_the_video_one_and_keeps_its_own() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating_interactive(&mut app);
        for (to, held, kept) in [(-1000., 980., 960.), (1000., 200., 200.), (-190., 390., 400.)] {
            let handle = center(cx, "activity-pip-resize");
            let end = handle + point(px(to), px(0.));
            cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
            frame(cx, &root, 16.);
            assert_eq!(card().unwrap()[2], held);
            assert_eq!(page(cx, &root).unwrap().0[2], held);
            cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
            settle(cx, &root);
            let height = activity_height(kept, false, MAX.1);
            assert_eq!(
                card(),
                Some([MAX.0 - 80. - kept, MAX.1 - 132. - height, kept, height])
            );
        }
        root.read_with(cx, |root, _| {
            assert_eq!(root.pip_place(PipWindowKind::Activity).1, 400.);
            assert_eq!(root.pip_place(PipWindowKind::Video).1, WIDTH);
        });
    });
}

#[test]
fn the_heights_are_the_official_ones_and_fit_the_window() {
    assert_eq!(activity_height(320., false, 720.), 180.);
    assert_eq!(activity_height(320., true, 720.), 410.);
    assert_eq!(activity_height(960., true, 720.), 540.);
    assert_eq!(activity_height(480., true, 720.), 508.);
}

#[test]
fn the_header_s_buttons_expand_go_back_and_leave() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating_interactive(&mut app);
        assert!(cx.debug_bounds("activity-pip-title").is_none(), "closed");
        root.update(cx, |root, _| root.activities.pip_controls_pinned = true);
        settle(cx, &root);
        // Open, the header reaches above the window and the page stays where it was.
        let header = cx.debug_bounds("activity-pip-header").unwrap();
        assert_eq!(f32::from(header.origin.y), 860.);
        assert_eq!(f32::from(header.size.height), 40.);
        assert_eq!(page(cx, &root).unwrap().0, [1000., 900., 320., 168.]);

        let expand = center(cx, "activity-pip-expand");
        cx.simulate_click(expand, Modifiers::none());
        // On the way the page has its new size, cut to the window.
        frame(cx, &root, 0.);
        frame(cx, &root, 100.);
        let (whole, shown) = page(cx, &root).unwrap();
        assert_eq!(whole[3], 398.);
        assert!(shown[3] > 168. && shown[3] < 398., "{shown:?}");
        settle(cx, &root);
        assert_eq!(card(), Some([1000., 658., 320., 410.]));
        assert_eq!(page(cx, &root).unwrap().1[3], 398.);

        let title = center(cx, "activity-pip-title");
        cx.simulate_click(title, Modifiers::none());
        settle(cx, &root);
        assert_eq!(card(), None, "back in the call");
        assert_eq!(page(cx, &root), None);
        root.read_with(cx, |root, _| assert!(root.activity_stage_focused()));

        root.update(cx, |root, _| root.select(500, Some(501)));
        settle(cx, &root);
        let leave = center(cx, "activity-pip-leave");
        cx.simulate_click(leave, Modifiers::none());
        settle(cx, &root);
        assert_eq!(card(), None);
        root.read_with(cx, |root, _| assert!(root.activities.running.is_none()));
    });
}

#[test]
fn a_layer_over_the_page_takes_it_off_the_screen() {
    fn shown(cx: &mut VisualTestContext, root: &Entity<Root>) -> bool {
        settle(cx, root);
        cx.update(|window, cx| {
            let root = root.read(cx);
            root.web_frames.painted.borrow_mut().test_layers(window);
            root.web_surface_shown(PIP_ANCHOR)
        }) && page(cx, root).is_some()
    }
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating(&mut app);
        assert!(shown(cx, &root));
        let menu = |at: Point<gpui::Pixels>| {
            move |root: &mut Root, cx: &mut gpui::Context<Root>| {
                root.open_text_selection_menu("word".to_owned(), at, cx);
            }
        };
        root.update(cx, menu(point(px(1100.), px(920.))));
        assert!(!shown(cx, &root), "a menu on the page");
        root.update(cx, |root, cx| root.close_context_menu(cx));
        assert!(shown(cx, &root));
        root.update(cx, menu(point(px(500.), px(300.))));
        assert!(shown(cx, &root), "a menu elsewhere");
        root.update(cx, |root, cx| {
            root.close_context_menu(cx);
            root.open_settings(cx);
        });
        // In the first frame without the window: no other may follow it.
        frame(cx, &root, 16.);
        assert_eq!(page(cx, &root), None, "User Settings");
        assert_eq!(card(), None);
    });
}

/// The page's box in a popped-out window, in that window's pixels.
fn outside_page(root: &Entity<Root>, window: &VisualTestContext) -> Option<[f32; 4]> {
    root.read_with(window, |root, _| {
        let place = root.activities.outside.painted.borrow().last_place(STAGE_ANCHOR)?;
        let (frame, clip) = (place.frame, place.shown?);
        assert!(
            clip.x <= frame.x
                && clip.y <= frame.y
                && clip.x + clip.width >= frame.x + frame.width
                && clip.y + clip.height >= frame.y + frame.height,
            "nothing cuts it: {frame:?} under {clip:?}"
        );
        Some([frame.x, frame.y, frame.width, frame.height])
    })
}

/// Answers the request for a new ticket with `ok`.
fn answer_reload(cx: &mut VisualTestContext, root: &Entity<Root>, ok: bool) {
    root.update(cx, |root, cx| {
        let running = root.activities.running.as_ref().unwrap();
        assert!(running.refreshing, "a new ticket was asked for");
        assert_eq!(running.page(), None);
        let key = format!("activity:reload:{}", running.application_id);
        let body = if ok {
            serde_json::json!({"ok": true, "status": 200, "body": {"ticket": "new"}})
        } else {
            serde_json::json!({"ok": false, "status": 500, "body": {}})
        };
        assert!(root.activity_fetched(&key, &body, cx));
    });
}

/// Pop Out in the call (`gE` of module 56129): the call goes to its window with the activity's page on its stage, and
/// comes back with it. The page opens with a new ticket each time.
#[test]
fn pop_out_in_a_call_takes_the_page_with_the_call_and_back() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating(&mut app);
        for x in [1160., 1170.] {
            cx.simulate_mouse_move(point(px(x), px(978.)), None, Modifiers::none());
        }
        settle(cx, &root);
        let popout = center(cx, "activity-pip-popout");
        cx.simulate_click(popout, Modifiers::none());
        settle(cx, &root);
        root.read_with(cx, |root, _| {
            assert!(matches!(
                root.voice_alert,
                Some(VoiceAlert::ReloadActivity { in_popout: false, alone: false, .. })
            ));
        });
        root.update(cx, |root, _| root.voice_alert = None);

        let weak = root.downgrade();
        let handle = cx.update(|_, cx| {
            cx.open_window(Default::default(), move |_, cx| {
                cx.new(|cx| crate::ui::call_popout::Popout::new_for_test(weak, cx))
            })
            .unwrap()
        });
        root.update(cx, |root, _| root.vv.popout = Some(handle));
        settle(cx, &root);
        assert_eq!(card(), None, "no floating window while the call is popped out");
        let mut inside = VisualTestContext::from_window(handle.into(), cx);
        let draw = |inside: &mut VisualTestContext| {
            for _ in 0..3 {
                handle.update(inside, |_, _, cx| cx.notify()).unwrap();
                inside.run_until_parked();
            }
        };
        draw(&mut inside);
        assert_eq!(outside_page(&root, &inside), None, "a spinner until the ticket is there");
        answer_reload(cx, &root, true);
        draw(&mut inside);
        assert!(outside_page(&root, &inside).is_some());

        root.update(cx, |root, cx| root.close_call_popout(cx));
        settle(cx, &root);
        assert!(card().is_some());
        answer_reload(cx, &root, true);
        settle(cx, &root);
        assert_eq!(page(cx, &root).unwrap().0, card().unwrap());
    });
}

/// Pop Out without a call (modules 289287 and 555444): the activity goes to a window of its own under a 48px header,
/// and comes back when that window closes.
#[test]
fn an_activity_of_a_text_channel_pops_out_alone_and_comes_back() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating(&mut app);
        root.update(cx, |root, cx| {
            root.call = None;
            root.activities.running.as_mut().unwrap().channel = 501;
            cx.notify();
        });
        settle(cx, &root);
        assert_eq!(card(), None, "on the text channel's own stage");
        let popout = center(cx, "activity-stage-popout");
        cx.simulate_click(popout, Modifiers::none());
        settle(cx, &root);
        root.update(cx, |root, _| {
            assert!(matches!(
                root.voice_alert.take(),
                Some(VoiceAlert::ReloadActivity { in_popout: false, alone: true, .. })
            ));
        });

        let open = |cx: &mut VisualTestContext, root: &Entity<Root>| {
            root.update(cx, |root, cx| root.open_activity_window(cx));
            cx.run_until_parked();
            let handle = root
                .read_with(cx, |root, _| root.activities.window)
                .expect("the window");
            settle(cx, root);
            handle
        };
        let handle = open(cx, &root);
        assert!(cx.debug_bounds("activity-stage-popout").is_none(), "nothing is left on the stage");
        assert_eq!(card(), None);
        answer_reload(cx, &root, true);
        let mut inside = VisualTestContext::from_window(handle.into(), cx);
        inside.simulate_resize(size(px(854.), px(480.)));
        inside.run_until_parked();
        assert_eq!(inside.window_title().as_deref(), Some("Watch Together"));
        let scale = inside.update(|window, _| window.scale_factor());
        assert_eq!(
            outside_page(&root, &inside),
            Some([0., 32., 854., 448.].map(|side| side * scale))
        );
        for id in [
            "activity-window-on-top",
            "activity-window-pop-in",
            "activity-window-fullscreen",
            "activity-window-more",
        ] {
            let at = inside.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
            assert_eq!(f32::from(at.center().y), 16., "{id}");
        }
        // On Windows the header is the title bar, with the window's three buttons in its corner.
        let more = f32::from(inside.debug_bounds("activity-window-more").unwrap().right());
        assert_eq!(more, if cfg!(windows) { 854. - 104. - 16. } else { 822. });
        let bar = |inside: &mut VisualTestContext| {
            let bar = inside.debug_bounds("activity-window-bar")?;
            Some([bar.left(), bar.top(), bar.size.width, bar.size.height].map(f32::from))
        };
        if cfg!(windows) {
            assert_eq!(bar(&mut inside), Some([750., 0., 104., 32.]));
            // Without the header a bar as wide as the window moves it.
            let page = root.update(cx, |root, _| {
                root.activities.running.as_mut().unwrap().url.take()
            });
            settle(cx, &root);
            assert!(inside.debug_bounds("activity-window-header").is_none());
            assert_eq!(bar(&mut inside), Some([0., 0., 854., 32.]));
            root.update(cx, |root, _| {
                root.activities.running.as_mut().unwrap().url = page;
            });
            settle(cx, &root);
        }

        // Its close button.
        assert!(inside.simulate_close());
        settle(cx, &root);
        root.read_with(cx, |root, _| {
            assert!(root.activities.window.is_none());
            assert!(root.activities.running.is_some(), "the activity goes on");
        });
        answer_reload(cx, &root, true);
        settle(cx, &root);
        assert!(cx.debug_bounds("activity-stage-popout").is_some(), "back on the stage");

        // A ticket that is refused brings it back with the one it has.
        let url = root.read_with(cx, |root, _| {
            root.activities.running.as_ref().unwrap().url.clone()
        });
        open(cx, &root);
        answer_reload(cx, &root, false);
        settle(cx, &root);
        root.read_with(cx, |root, _| {
            assert!(root.activities.window.is_none());
            assert!(root.activities.dialog_open());
            let running = root.activities.running.as_ref().unwrap();
            assert_eq!((running.page(), &running.url), (url.as_deref(), &url));
        });

        // Leave Activity takes the window with it.
        open(cx, &root);
        root.update(cx, |root, cx| root.leave_activity(cx));
        settle(cx, &root);
        root.read_with(cx, |root, _| assert!(root.activities.window.is_none()));
    });
}
