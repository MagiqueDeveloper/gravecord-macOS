//! The width of the member list of a server or a group DM. Not in the pinned client, whose list keeps the width of the
//! density (`--custom-member-list-width`, stylesheet 419070): here the list's left edge can be dragged, as the channel
//! list's right edge can, and a double click on it gives the list its own width back.

use super::{Root, color, regions, theme_layout, thread_side};
use gpui::{
    AnyElement, Context, MouseButton, MouseDownEvent, MouseMoveEvent, div, prelude::*, px,
};

/// The narrowest the edge can be dragged to: a row keeps its avatar and a few letters of the name.
const MIN: f32 = 160.;
const MAX: f32 = 420.;
const STORAGE: &str = "member-list-width";
/// How wide the edge takes the pointer, as at the channel list.
const HANDLE: f32 = 8.;

#[derive(Default)]
pub(super) struct MemberWidth {
    /// The width the edge was dragged to; `None` for the list's own.
    chosen: Option<f32>,
    /// While the edge is dragged: where the pointer and the width were at its start.
    dragging: Option<(f32, f32)>,
}

impl MemberWidth {
    /// The width of the last run.
    pub(super) fn load() -> Self {
        let kept = (!crate::storage::is_capture_run())
            .then(|| crate::storage::get(STORAGE))
            .flatten();
        Self {
            chosen: kept.as_ref().and_then(kept_width),
            dragging: None,
        }
    }

    pub(super) fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }
}

fn kept_width(value: &serde_json::Value) -> Option<f32> {
    Some((value.as_f64()? as f32).clamp(MIN, MAX))
}

/// The widest the list can be dragged to where `room` is left for it and the chat: the chat keeps its 400px. The
/// list's `own` width is always within reach.
fn widest(own: f32, room: f32) -> f32 {
    (room - thread_side::CHAT_MIN).clamp(own.clamp(MIN, MAX), MAX)
}

/// The width that is drawn. A window too narrow for the `chosen` one draws less and leaves the choice as it is.
fn drawn(chosen: Option<f32>, own: f32, room: f32) -> f32 {
    chosen.map_or(own, |chosen| chosen.clamp(MIN, widest(own, room)))
}

impl Root {
    /// The list's width where nobody dragged it: what a CSS theme gives it, else the density's.
    fn member_list_own_width(&self) -> f32 {
        super::theme_member_list_width().unwrap_or_else(|| self.ui_density().member_list_width())
    }

    /// What the page has for the chat and the member list together.
    fn member_list_room(&self) -> f32 {
        let mod_view = if self.mod_view_here() { 480. } else { 0. };
        self.page_width_for(self.viewport.0)
            - Self::member_list_separation()
            - self.sidebar_chat_room()
            - mod_view
    }

    /// The width of the member list of a server and of a group DM.
    pub(super) fn member_list_width(&self) -> f32 {
        drawn(
            self.member_width.chosen,
            self.member_list_own_width(),
            self.member_list_room(),
        )
    }

    /// `.member_Iy0c7A`: `max-width: calc(var(--custom-member-list-width) - 16px)` (stylesheet 40791).
    pub(super) fn member_row_width(&self) -> f32 {
        self.member_list_width() - 16.
    }

    /// How much wider than the density's width the list is, for what has a fixed width in it.
    pub(super) fn member_list_growth(&self) -> f32 {
        self.member_list_width() - self.ui_density().member_list_width()
    }

    pub(super) fn member_width_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some((start_x, start_width)) = self.member_width.dragging else {
            return;
        };
        if !event.dragging() {
            self.member_width_end(cx);
            return;
        }
        let widest = widest(self.member_list_own_width(), self.member_list_room());
        let next = (start_width + start_x - f32::from(event.position.x)).clamp(MIN, widest);
        if (next - self.member_list_width()).abs() <= 0.25 {
            return;
        }
        self.member_width.chosen = Some(next);
        // Neither the server list, the channel list, the account panel nor the title bar changes with it. The main view
        // draws the message box itself.
        let beside = [
            regions::Kind::Header,
            regions::Kind::Messages,
            regions::Kind::Members,
        ];
        if regions::wake_kinds(cx, &beside) {
            regions::wake_main(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn member_width_end(&mut self, cx: &mut Context<Self>) {
        if self.member_width.dragging.take().is_none() {
            return;
        }
        if let Some(chosen) = self.member_width.chosen
            && !crate::storage::is_capture_run()
        {
            crate::storage::set(STORAGE, serde_json::Value::from(f64::from(chosen)));
        }
        cx.notify();
    }

    fn member_width_press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        cx.stop_propagation();
        if event.click_count >= 2 {
            self.member_width = MemberWidth::default();
            if !crate::storage::is_capture_run() {
                crate::storage::remove(STORAGE);
            }
        } else {
            self.clear_transient_hovers();
            self.voice_hover_dismiss(cx);
            self.tip = None;
            self.member_width.dragging =
                Some((f32::from(event.position.x), self.member_list_width()));
        }
        cx.notify();
    }

    /// The edge that is dragged, for the box that holds the list and what separates it from the chat. It covers the end
    /// of the chat and the start of the list, short of the chat's scrollbar; in a floating-panel theme the middle of the
    /// gap.
    pub(super) fn member_width_handle(&self, cx: &mut Context<Self>) -> AnyElement {
        let dragging = self.member_width.is_dragging();
        let edge = theme_layout().map_or(1., |layout| layout.gap / 2.);
        div()
            .id("member-resize-handle")
            .debug_selector(|| "member-resize-handle".into())
            .occlude()
            .group("member-resize")
            .absolute()
            .left(px(edge - HANDLE / 2.))
            .top_0()
            .bottom_0()
            .w(px(HANDLE))
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .flex()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.member_width_press(event, cx)
                }),
            )
            .child(
                div()
                    .w(px(4.))
                    .h_full()
                    .when(dragging, |bar| bar.bg(color("--background-mod-strong")))
                    .when(!dragging, |bar| {
                        bar.group_hover("member-resize", |style| {
                            style.bg(color("--background-mod-strong"))
                        })
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX, MIN, drawn, kept_width, widest};
    use serde_json::json;

    /// The page of a 1280px window less the 1px before the list.
    const WIDE: f32 = 904.;
    /// That of a 940px window, the smallest one.
    const NARROW: f32 = 564.;

    #[test]
    fn nobody_who_never_dragged_gets_another_width() {
        for own in [200., 256., 264., 268.] {
            for room in [0., NARROW, WIDE] {
                assert_eq!(drawn(None, own, room), own);
            }
        }
    }

    #[test]
    fn the_chat_keeps_its_room_and_the_choice_stays() {
        assert_eq!(widest(264., WIDE), MAX);
        assert_eq!(widest(264., 700.), 300.);
        // The list's own width stays within reach where the chat has less than it needs anyway.
        assert_eq!(widest(264., NARROW), 264.);
        assert_eq!(widest(100., 0.), MIN);

        let chosen = Some(400.);
        assert_eq!(drawn(chosen, 264., NARROW), 264.);
        assert_eq!(drawn(chosen, 264., 700.), 300.);
        assert_eq!(drawn(chosen, 264., WIDE), 400.);
        assert_eq!(drawn(Some(170.), 264., NARROW), 170.);
    }

    #[test]
    fn a_kept_width_is_within_the_limits() {
        assert_eq!(kept_width(&json!(200.5)), Some(200.5));
        assert_eq!(kept_width(&json!(10)), Some(MIN));
        assert_eq!(kept_width(&json!(4000)), Some(MAX));
        assert_eq!(kept_width(&json!(null)), None);
        assert_eq!(kept_width(&json!("wide")), None);
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::super::watched::{GUILD, frame, in_a_guild, one_channel, settle};
    use super::{MAX, MIN, Root, regions};
    use gpui::{
        Bounds, Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
        VisualTestContext, point, px, size,
    };
    use serde_json::json;

    const SHORT: u64 = 50;
    /// A name and a status longer than the widest list.
    const LONG: u64 = 51;
    const GROUP: u64 = 60;

    fn fill(root: &Entity<Root>, cx: &mut VisualTestContext) {
        let long = "a long line that goes on ".repeat(6);
        root.update(cx, |root, cx| {
            let member = |id: u64, name: &str, activities: serde_json::Value| {
                json!({"member": {
                    "user": {"id": id.to_string(), "username": name, "discriminator": "0"},
                    "nick": null, "roles": [],
                    "presence": {"status": "online", "activities": activities},
                }})
            };
            let status = json!([{
                "type": 4, "name": "Custom Status", "id": "custom", "state": long,
            }]);
            root.stores.dispatch(
                "GUILD_MEMBER_LIST_UPDATE",
                &json!({
                    "guild_id": GUILD.to_string(), "id": "everyone",
                    "groups": [{"id": "online", "count": 2}],
                    "ops": [{"op": "SYNC", "range": [0, 99], "items": [
                        {"group": {"id": "online", "count": 2}},
                        member(SHORT, "ada", json!([])),
                        member(LONG, &long, status),
                    ]}],
                }),
            );
            root.show_members = true;
            cx.notify();
        });
        settle(cx);
    }

    /// Where `part` is drawn, with nothing taken from the last frame.
    fn bounds(root: &Entity<Root>, cx: &mut VisualTestContext, part: &str) -> Bounds<Pixels> {
        root.update(cx, |_, cx| cx.notify());
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds(Box::leak(part.to_owned().into_boxed_str()))
            .unwrap_or_else(|| panic!("{part} is not drawn"))
    }

    fn edge(root: &Entity<Root>, cx: &mut VisualTestContext) -> Point<Pixels> {
        bounds(root, cx, "member-resize-handle").center()
    }

    fn press(cx: &mut VisualTestContext, at: Point<Pixels>, click_count: usize) {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    fn release(cx: &mut VisualTestContext, at: Point<Pixels>, click_count: usize) {
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            click_count,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// Drags the edge until the list is `width` wide, or as near to it as it goes.
    fn drag_to(root: &Entity<Root>, cx: &mut VisualTestContext, width: f32) {
        let from = edge(root, cx);
        let now = root.read_with(cx, |root, _| root.member_list_width());
        let to = point(from.x + px(now - width), from.y);
        press(cx, from, 1);
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        release(cx, to, 1);
        settle(cx);
    }

    fn width(root: &Entity<Root>, cx: &mut VisualTestContext) -> f32 {
        root.read_with(cx, |root, _| root.member_list_width())
    }

    #[test]
    fn rows_names_and_statuses_are_as_wide_as_the_dragged_list() {
        in_a_guild(one_channel(), |root, cx, _| {
            fill(root, cx);
            for (to, expected) in [(264., 264.), (50., MIN), (210., 210.), (900., MAX)] {
                drag_to(root, cx, to);
                assert_eq!(width(root, cx), expected);
                for id in [SHORT, LONG] {
                    let row = bounds(root, cx, &format!("member-row-{id}"));
                    assert_eq!(row.size.width, px(expected));
                    assert_eq!(row.right(), px(1280.), "the list stays at the window's edge");
                }
                let row = bounds(root, cx, &format!("member-row-{LONG}"));
                // 8px before the row, 8 in it, the avatar and 12 after it; 16px are left at the end.
                for part in ["name", "line"] {
                    let text = bounds(root, cx, &format!("member-{part}-{LONG}"));
                    assert_eq!(text.left(), row.left() + px(60.), "{part} at {expected}");
                    // A text that is cut ends within a letter of its room.
                    let spare = f32::from(row.right() - px(16.) - text.right());
                    assert!((-0.5..16.).contains(&spare), "{part} at {expected}: {spare}");
                }
            }
        });
    }

    #[test]
    fn a_double_click_gives_the_list_its_own_width_back() {
        in_a_guild(one_channel(), |root, cx, _| {
            fill(root, cx);
            // A click alone chooses nothing.
            let at = edge(root, cx);
            press(cx, at, 1);
            release(cx, at, 1);
            root.read_with(cx, |root, _| assert_eq!(root.member_width.chosen, None));

            drag_to(root, cx, 340.);
            assert_eq!(width(root, cx), 340.);
            let at = edge(root, cx);
            press(cx, at, 1);
            release(cx, at, 1);
            press(cx, at, 2);
            release(cx, at, 2);
            root.read_with(cx, |root, _| {
                assert_eq!(root.member_width.chosen, None);
                assert!(!root.member_width.is_dragging());
            });
            assert_eq!(width(root, cx), 264.);
        });
    }

    #[test]
    fn a_small_window_draws_less_and_keeps_the_choice() {
        in_a_guild(one_channel(), |root, cx, _| {
            fill(root, cx);
            drag_to(root, cx, 420.);
            let row = format!("member-row-{SHORT}");
            assert_eq!(bounds(root, cx, &row).size.width, px(420.));
            cx.simulate_resize(size(px(940.), px(500.)));
            settle(cx);
            assert_eq!(bounds(root, cx, &row).size.width, px(264.));
            root.read_with(cx, |root, _| assert_eq!(root.member_width.chosen, Some(420.)));
            cx.simulate_resize(size(px(1280.), px(720.)));
            settle(cx);
            assert_eq!(bounds(root, cx, &row).size.width, px(420.));
        });
    }

    #[test]
    fn a_group_has_the_same_width() {
        in_a_guild(one_channel(), |root, cx, _| {
            fill(root, cx);
            drag_to(root, cx, 200.);
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "CHANNEL_CREATE",
                    &json!({"id": GROUP.to_string(), "type": 3, "recipients": [
                        {"id": SHORT.to_string(), "username": "ada"},
                        {"id": LONG.to_string(), "username": "ben"},
                    ]}),
                );
                root.guild = None;
                root.channel = Some(GROUP);
                root.group_members = true;
                cx.notify();
            });
            settle(cx);
            let row = format!("member-row-{SHORT}");
            assert_eq!(bounds(root, cx, &row).size.width, px(200.));
            drag_to(root, cx, 300.);
            assert_eq!(bounds(root, cx, &row).size.width, px(300.));
        });
    }

    /// A move redraws the header, the chat, the list and the main view, which has the message box; one of the channel
    /// list's edge redraws every area, and more than once.
    #[test]
    fn a_drag_redraws_only_what_stands_beside_the_edge() {
        const MOVES: u32 = 4;
        in_a_guild(one_channel(), |root, cx, watch| {
            fill(root, cx);
            let drag = |from: Point<Pixels>, cx: &mut VisualTestContext| {
                press(cx, from, 1);
                settle(cx);
                watch.take();
                let mut at = from;
                for _ in 0..MOVES {
                    at.x -= px(10.);
                    cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
                    frame(cx, 16);
                    frame(cx, 16);
                }
                let asked = watch.take();
                release(cx, at, 1);
                settle(cx);
                asked
            };
            let from = edge(root, cx);
            let members = drag(from, cx);
            assert_eq!(width(root, cx), 264. + 40.);
            let beside = [
                regions::Kind::Header,
                regions::Kind::Messages,
                regions::Kind::Members,
            ]
            .map(|kind| kind as usize);
            for (index, name) in regions::NAMES.iter().enumerate() {
                if beside.contains(&index) {
                    assert!(members[index] >= MOVES, "{name}: {members:?}");
                } else {
                    assert_eq!(members[index], 0, "{name}: {members:?}");
                }
            }
            assert!(members[regions::KINDS] >= MOVES, "main: {members:?}");
            let channels = drag(point(px(375.), px(400.)), cx);
            let areas = |asked: &[u32]| asked[..regions::KINDS].iter().sum::<u32>();
            println!("asked to draw again in {MOVES} moves: {members:?}, channel list {channels:?}");
            assert!(
                areas(&channels) >= 2 * areas(&members),
                "{members:?}, channel list {channels:?}"
            );
        });
    }
}
