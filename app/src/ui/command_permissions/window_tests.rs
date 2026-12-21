//! Clicks on a modal backdrop, card, buttons, and nested picker.
use super::{PickerMode, Root};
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
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
        let layer = self
            .root
            .update(cx, |root, cx| root.command_permissions_layer(cx));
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
            .children(layer)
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
fn modal_and_nested_picker_block_behind_and_keep_card_open() {
    window_test(|app| {
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let root = app.new(|cx| Root::new(requests, updates, cx));
        root.update(app, |root, cx| {
            root.script_command_permissions("picker", cx);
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

        let modal_bounds = cx
            .debug_bounds("cmd-perms-modal")
            .expect("no command permissions modal");
        let picker_bounds = cx
            .debug_bounds("cmd-perms-picker-modal")
            .expect("no command permissions picker");
        let outside = point(px(12.), px(12.));
        assert!(!modal_bounds.contains(&outside));

        // Right press outside on the backdrop does not reach behind.
        cx.simulate_mouse_down(outside, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(outside, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_right, 0, "right press leaked past modal backdrop");
        });

        // Pressing the picker card's empty area keeps the picker open and reaches nothing behind.
        let picker_empty = point(
            picker_bounds.left() + px(14.),
            picker_bounds.top() + px(14.),
        );
        cx.simulate_click(picker_empty, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            let m = root.command_permissions.as_ref().expect("modal closed");
            assert_eq!(m.picker, Some(PickerMode::RolesAndMembers));
        });
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_left, 0);
        });

        // Clicking Cancel inside the picker closes only the picker; parent overwrites stay intact.
        let before_overwrites = root.read_with(cx, |root, _| {
            root.command_permissions
                .as_ref()
                .expect("modal closed")
                .overwrites
                .len()
        });
        let picker_cancel = cx
            .debug_bounds("cmd-perms-picker-cancel")
            .expect("no picker cancel button");
        cx.simulate_click(picker_cancel.center(), Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            let m = root.command_permissions.as_ref().expect("modal closed");
            assert_eq!(m.picker, None, "picker cancel button did not close picker");
            assert_eq!(m.overwrites.len(), before_overwrites);
        });
        host.read_with(cx, |host, _| assert_eq!(host.behind_left, 0));

        // Re-open picker and click outside the picker over the parent modal's Cancel button:
        // closes only the picker, not the parent modal.
        root.update(cx, |root, cx| {
            if let Some(m) = root.command_permissions.as_mut() {
                m.picker = Some(PickerMode::RolesAndMembers);
            }
            cx.notify();
        });
        cx.run_until_parked();
        let parent_cancel = cx
            .debug_bounds("cmd-perms-cancel")
            .expect("no parent cancel button");
        cx.simulate_click(parent_cancel.center(), Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            let m = root
                .command_permissions
                .as_ref()
                .expect("picker backdrop click leaked to parent Cancel and closed modal");
            assert_eq!(m.picker, None);
        });
        host.read_with(cx, |host, _| assert_eq!(host.behind_left, 0));

        // Pressing the parent modal card's empty area keeps it open.
        let modal_empty = point(modal_bounds.left() + px(14.), modal_bounds.top() + px(14.));
        cx.simulate_click(modal_empty, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.command_permissions.is_some(), "empty card click closed modal");
        });
        host.read_with(cx, |host, _| assert_eq!(host.behind_left, 0));

        // Outside press on the backdrop closes the modal and nothing behind runs.
        cx.simulate_click(outside, Modifiers::none());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.command_permissions.is_none(), "outside click did not close modal");
        });
        host.read_with(cx, |host, _| {
            assert_eq!(host.behind_left, 0, "outside click leaked to element behind modal");
        });
    });
}
