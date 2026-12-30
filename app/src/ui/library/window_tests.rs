//! Outside left and right clicks on the library game context menu.
use super::Root;
use crate::net::request_channel;
use gpui::{
    Entity, IntoElement, Modifiers, MouseButton, Render, TestAppContext, Window, div, point,
    prelude::*, px,
};

struct Host {
    root: Entity<Root>,
    behind_left: usize,
    behind_right: usize,
}

impl Render for Host {
    fn render(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let menu = self
            .root
            .update(cx, |root, cx| root.library_game_menu_layer(window, cx));
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("behind")
                    .absolute()
                    .inset_0()
                    .on_click(cx.listener(|this, _, _, _| this.behind_left += 1))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, _, _| this.behind_right += 1),
                    ),
            )
            .children(menu)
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
fn context_menu_blocks_left_outside_and_retargets_right_outside() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, cx| {
            root.script_library_game_menu("installed", cx);
        });
        let shown = root.clone();
        let (host, cx) = app.add_window_view(|_, cx| {
            cx.observe(&shown, |_, _, cx| cx.notify()).detach();
            Host {
                root: shown,
                behind_left: 0,
                behind_right: 0,
            }
        });
        cx.run_until_parked();

        let menu_bounds = cx
            .debug_bounds("library-game-context-menu")
            .expect("no library context menu");
        let outside = point(px(16.), px(16.));
        assert!(!menu_bounds.contains(&outside));

        // Left press outside closes the menu and does not click what is behind it.
        cx.simulate_click(outside, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.library.game_menu.is_none(), "outside left press did not close menu");
        });
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_left, 0, "outside left press leaked to element behind menu");
        });

        // Right press outside closes the menu and retargets to the element underneath, matching other context menus.
        root.update(cx, |root, cx| {
            root.script_library_game_menu("installed", cx);
        });
        cx.run_until_parked();
        cx.simulate_mouse_down(outside, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(outside, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.library.game_menu.is_none(), "outside right press did not close menu");
        });
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_right, 1, "outside right press did not retarget");
        });
    });
}
