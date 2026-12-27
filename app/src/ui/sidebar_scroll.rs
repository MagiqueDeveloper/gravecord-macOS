//! The thin draggable scrollbar shared by the guild channel list and the DM list.
use super::color;
use gpui::{
    Bounds, DispatchPhase, HitboxBehavior, IntoElement, MouseButton, ScrollHandle, Styled,
    TouchRegion, canvas, fill, point, px, size,
};
use std::{cell::Cell, rc::Rc};

#[derive(Default)]
pub(super) struct SidebarScrollbar {
    pub handle: ScrollHandle,
    grab: Rc<Cell<Option<f32>>>,
}

/// Where each server's channel list was scrolled to, as `DimensionStore` keeps it (module 72314
/// `getGuildDimensions`): a server comes back at the place it was left at.
#[derive(Default)]
pub(super) struct Places {
    shown: Option<dc_state::Id>,
    kept: std::collections::HashMap<dc_state::Id, f32>,
}

/// What the list does when another server's channels take it over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Arrival {
    /// The server's list was up already.
    Stay,
    /// Back at the place it was left at.
    Back(f32),
    /// Never shown before: from the top, then to the open channel (module 616740 `componentDidUpdate`).
    First,
}

impl Places {
    /// The list shows `guild` now and is still scrolled to `scroll_y`, the last place of the server before it.
    pub(super) fn show(&mut self, guild: dc_state::Id, scroll_y: f32) -> Arrival {
        let Some(before) = self.shown.replace(guild) else {
            return Arrival::First;
        };
        if before == guild {
            return Arrival::Stay;
        }
        self.kept.insert(before, scroll_y);
        match self.kept.get(&guild) {
            Some(place) => Arrival::Back(*place),
            None => Arrival::First,
        }
    }
}

/// The row the channel list holds still while the rows above it come, go or change height: the first one that
/// starts in view (module 74533, the `anchor` its layout effect scrolls back to).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Anchor {
    guild: dc_state::Id,
    row: dc_state::Id,
    top: f32,
}

impl Anchor {
    /// The row to hold in the list scrolled to `scroll_y`; `rows` are its rows and their tops, in order.
    /// A list at its top holds none.
    pub(super) fn pick(
        guild: dc_state::Id,
        scroll_y: f32,
        rows: &[(dc_state::Id, f32)],
    ) -> Option<Self> {
        if scroll_y <= 0. {
            return None;
        }
        let at = rows.partition_point(|(_, top)| *top < scroll_y);
        rows.get(at).map(|&(row, top)| Self { guild, row, top })
    }

    /// How far the list has to scroll for the row to stay where it was. Nothing when the row is gone.
    pub(super) fn moved(self, guild: dc_state::Id, rows: &[(dc_state::Id, f32)]) -> f32 {
        if self.guild != guild {
            return 0.;
        }
        rows.iter()
            .find(|(row, _)| *row == self.row)
            .map_or(0., |(_, top)| top - self.top)
    }
}

#[derive(Clone, Copy)]
struct Thumb {
    top: f32,
    height: f32,
    travel: f32,
    max: f32,
}

impl Thumb {
    fn new(view: f32, max: f32, offset: f32, bottom_inset: f32) -> Option<Self> {
        let track = view - 4. - bottom_inset;
        if max <= 0. || track <= 0. {
            return None;
        }
        let height = (track * view / (view + max)).max(24.).min(track);
        let travel = track - height;
        (travel > 0.).then(|| Self {
            top: 2. + travel * (offset / max).clamp(0., 1.),
            height,
            travel,
            max,
        })
    }

    fn offset(self, y: f32, grab: f32) -> f32 {
        self.max * ((y - grab - 2.) / self.travel).clamp(0., 1.)
    }
}

impl SidebarScrollbar {
    pub fn with_handle(handle: ScrollHandle) -> Self {
        Self {
            handle,
            grab: Default::default(),
        }
    }

    pub fn bar_with_bottom(&self, bottom_inset: f32) -> impl IntoElement {
        self.build_bar(None, bottom_inset)
    }

    pub fn bar_notifying_with_bottom(
        &self,
        root: gpui::WeakEntity<super::Root>,
        bottom_inset: f32,
    ) -> impl IntoElement {
        self.build_bar(Some(root), bottom_inset)
    }

    fn build_bar(
        &self,
        notify: Option<gpui::WeakEntity<super::Root>>,
        bottom_inset: f32,
    ) -> impl IntoElement {
        let handle = self.handle.clone();
        let grab = self.grab.clone();
        canvas(
            move |bounds, window, _| {
                let list = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                // Leave the outer four pixels to the sidebar resize handle, and stop the track above
                // `::-webkit-scrollbar-track { margin-bottom: 16px }` so it clears the floating user panel.
                let track_h = (bounds.size.height - px(bottom_inset)).max(px(0.));
                let gutter = Bounds::new(
                    point(bounds.right() - px(12.), bounds.top()),
                    size(px(8.), track_h),
                );
                let hit = window.insert_hitbox(gutter, HitboxBehavior::Normal);
                (list, hit)
            },
            move |bounds, (list, hit), window, _| {
                let Some(thumb) = Thumb::new(
                    f32::from(bounds.size.height),
                    f32::from(handle.max_offset().y),
                    -f32::from(handle.offset().y),
                    bottom_inset,
                ) else {
                    grab.set(None);
                    return;
                };
                window.insert_touch_region(TouchRegion::Drag, hit.clone());
                let inside = list.is_hovered(window);
                if inside || grab.get().is_some() {
                    let area = Bounds::new(
                        point(bounds.right() - px(10.), bounds.top() + px(thumb.top)),
                        size(px(4.), px(thumb.height)),
                    );
                    window.paint_quad(
                        fill(area, color("--scrollbar-thin-thumb")).corner_radii(px(2.)),
                    );
                }
                let scroll = |y: f32| point(px(0.), px(-y));
                let top = bounds.top();
                let (down_grab, down_handle, down_notify) =
                    (grab.clone(), handle.clone(), notify.clone());
                window.on_mouse_event(move |event: &gpui::MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Left
                        && hit.is_hovered(window)
                    {
                        let y = f32::from(event.position.y - top);
                        let within = y - thumb.top;
                        let offset = if (0. ..=thumb.height).contains(&within) {
                            within
                        } else {
                            thumb.height / 2.
                        };
                        down_grab.set(Some(offset));
                        down_handle.set_offset(scroll(thumb.offset(y, offset)));
                        if let Some(root) = &down_notify {
                            let _ = root.update(cx, |_, cx| cx.notify());
                        }
                        cx.stop_propagation();
                        window.refresh();
                    }
                });
                let (move_grab, move_handle, move_notify) =
                    (grab.clone(), handle.clone(), notify.clone());
                window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if let Some(offset) = move_grab.get() {
                        if event.pressed_button == Some(MouseButton::Left) {
                            move_handle.set_offset(scroll(
                                thumb.offset(f32::from(event.position.y - top), offset),
                            ));
                            if let Some(root) = &move_notify {
                                let _ = root.update(cx, |_, cx| cx.notify());
                            }
                            cx.stop_propagation();
                        } else {
                            move_grab.set(None);
                        }
                        window.refresh();
                    } else if inside != list.is_hovered(window) {
                        window.refresh();
                    }
                });
                let up_grab = grab.clone();
                window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && up_grab.take().is_some()
                    {
                        cx.stop_propagation();
                        window.refresh();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_s_channel_list_comes_back_where_it_was_left() {
        let mut places = Places::default();
        assert_eq!(places.show(1, 0.), Arrival::First);
        assert_eq!(places.show(1, 300.), Arrival::Stay);
        assert_eq!(places.show(2, 300.), Arrival::First);
        assert_eq!(places.show(1, 40.), Arrival::Back(300.));
        assert_eq!(places.show(2, 310.), Arrival::Back(40.));
        // Home and back: the list was not shown in between.
        assert_eq!(places.show(2, 40.), Arrival::Stay);
    }

    #[test]
    fn people_joining_a_voice_channel_above_leave_the_rows_in_view_where_they_are() {
        // Channel 2 is a voice channel above the view, 4 the first row that starts in it.
        let before = [(1, 100.), (2, 134.), (3, 200.), (4, 234.), (5, 268.)];
        let anchor = Anchor::pick(9, 210., &before).unwrap();
        let joined = [(1, 100.), (2, 134.), (3, 232.), (4, 266.), (5, 300.)];
        assert_eq!(anchor.moved(9, &joined), 32.);
        // They leave again, and the list is back where it was.
        let anchor = Anchor::pick(9, 242., &joined).unwrap();
        assert_eq!(anchor.moved(9, &before), -32.);
        // Someone joins a channel in view: the rows above it stay.
        let below = [(1, 100.), (2, 134.), (3, 200.), (4, 234.), (5, 300.)];
        assert_eq!(Anchor::pick(9, 210., &before).unwrap().moved(9, &below), 0.);
        // The row is gone, another server is open, the list is at its top, no row starts in view.
        assert_eq!(anchor.moved(9, &before[..2]), 0.);
        assert_eq!(anchor.moved(8, &before), 0.);
        assert_eq!(Anchor::pick(9, 0., &before), None);
        assert_eq!(Anchor::pick(9, 900., &before), None);
    }

    #[test]
    fn dragging_keeps_the_grab_point_and_reaches_both_ends() {
        let t = Thumb::new(200., 1000., 400., 0.).unwrap();
        assert!((t.offset(t.top + 8., 8.) - 400.).abs() < 0.01);
        assert_eq!(t.offset(-20., 8.), 0.);
        assert_eq!(t.offset(220., 8.), 1000.);
        assert!(Thumb::new(200., 0., 0., 0.).is_none());
    }

    #[test]
    fn bottom_inset_stops_thumb_above_floating_user_panel() {
        // `.scroller_ysO7Gy` has 4px bottom margin + 16px scrollbar-track bottom margin = 20px inset.
        // At max scroll the thumb must stay strictly above `view - 20 - 2` (6px above user panel top).
        let view = 600.;
        let max = 1800.;
        let inset = 20.;
        let t = Thumb::new(view, max, max, inset).unwrap();
        assert!(
            t.top + t.height <= view - inset - 2. + 0.01,
            "thumb bottom {} exceeded cleared edge {}",
            t.top + t.height,
            view - inset - 2.
        );
        assert!((t.offset(t.top + 4., 4.) - max).abs() < 0.01);
        assert_eq!(t.offset(0., 4.), 0.);
    }
}
