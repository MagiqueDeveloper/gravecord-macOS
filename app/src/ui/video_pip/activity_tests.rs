//! The running activity's floating window: the drag that moves the page with it, its size, its header's buttons, and
//! what takes the page off the screen.
use super::super::activity_host::PIP_ANCHOR;
use super::super::activity_host::call_tests::{VOICE, enter, root, with_stack};
use super::super::{Root, motion};
use super::{Corner, PipWindowKind, WIDTH, activity_height};
use gpui::{Entity, Modifiers, MouseButton, Point, TestAppContext, VisualTestContext, point, px};

/// `call_tests::root`'s window.
const MAX: (f32, f32) = (1400., 1200.);

/// In a voice call with the activity running and another channel on screen, the window at the bottom right.
fn floating(app: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
    let (root, cx) = root(app);
    root.update(cx, |root, cx| {
        root.video_pip.place = Some((Corner::BottomRight, [WIDTH; 2]));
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

#[test]
fn the_page_moves_with_the_window_and_docks_with_it() {
    with_stack(|| {
        let mut app = TestAppContext::single();
        let (root, cx) = floating(&mut app);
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
        let (root, cx) = floating(&mut app);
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
        let (root, cx) = floating(&mut app);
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
