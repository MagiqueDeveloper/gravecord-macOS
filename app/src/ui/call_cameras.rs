//! Companion tiles when the member strip is hidden (699707, 947580,
//! 306852). An active stream and its camera stay together. Drag and
//! resize the row from its inside corner, independently of video PiP.
use super::Root;
use super::video_pip::{Corner, Drag, PIP_DOCK_SPRING, PIP_DRAG_SPRING, settle};
use super::video_tiles::{Candidate, TileKind, shows_video};
use gpui::{AnyElement, Context, IntoElement, MouseButton, deferred, div, prelude::*, px};

const STORE: &str = "CameraPreviewPosition";
const GAP: f32 = 8.;
const SIDE: f32 = 16.;
const BOTTOM: f32 = 70.;
// CAMERA_PREVIEW in 806931. The width is per tile.
const NARROWEST: f32 = 160.;
const WIDEST: f32 = 480.;

#[derive(Clone, Copy)]
struct Resize {
    start_x: f32,
    start_width: f32,
    width: f32,
    count: usize,
}

#[derive(Default)]
pub(super) struct CallCameras {
    corner: Option<Corner>,
    width: Option<f32>,
    drag: Option<Drag>,
    resize: Option<Resize>,
    drawn_at: std::cell::Cell<Option<(f32, f32)>>,
}

impl CallCameras {
    pub(super) fn cancel(&mut self) {
        self.drag = None;
        self.resize = None;
    }
}

/// The focus's counterpart and then the local camera, without unrelated
/// cameras, duplicates, hidden shares or a prompt to start watching.
pub(super) fn companions<'a>(
    selected: &Candidate,
    others: impl Iterator<Item = (&'a Candidate, bool)> + Clone,
    me: Option<u64>,
) -> [Option<usize>; 2] {
    let camera = |id| {
        others
            .clone()
            .position(|(tile, _)| tile.user == id && shows_video(tile))
    };
    let local = me
        .filter(|id| selected.kind == TileKind::Stream || *id != selected.user)
        .and_then(camera);
    let partner = match selected.kind {
        TileKind::Stream if me != Some(selected.user) => camera(selected.user),
        TileKind::Stream => None,
        TileKind::User => others.clone().position(|(tile, hidden)| {
            tile.user == selected.user && tile.kind == TileKind::Stream && tile.connected && !hidden
        }),
    };
    [partner, local]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Layout {
    pub(super) tile: (f32, f32),
    count: usize,
    max: (f32, f32),
    top: f32,
    corner: Corner,
}

impl Layout {
    fn new(count: usize, max: (f32, f32), width: f32, corner: Corner, dm: bool) -> Self {
        debug_assert!((1..=2).contains(&count));
        let top = if dm { 70. } else { 50. };
        let total_gap = GAP * (count - 1) as f32;
        let available_x = (max.0 - SIDE * 2. - total_gap) / count as f32;
        // Allow a smaller rendering on a compact DM call. Keep the stored
        // width when the view gets smaller.
        let available_y = (max.1 - top - BOTTOM).max(1.) * 16. / 9.;
        let width = width
            .clamp(NARROWEST, WIDEST)
            .min(available_x)
            .min(available_y)
            .max(1.)
            .floor();
        let height = (width * 9. / 16.).round().max(1.);
        Self {
            tile: (width, height),
            count,
            max,
            top,
            corner,
        }
    }
    fn size(self) -> (f32, f32) {
        ((self.tile.0 + GAP) * self.count as f32 - GAP, self.tile.1)
    }
    fn docked(self) -> (f32, f32) {
        let (w, h) = self.size();
        let x = if self.corner.right() {
            self.max.0 - SIDE - w
        } else {
            SIDE
        };
        let y = if self.corner.top() {
            self.top
        } else {
            self.max.1 - h - BOTTOM
        };
        (x.round().max(0.), y.round().max(0.))
    }
    /// Leave the focused stream's zoom button reachable at bottom right.
    pub(super) fn zoom_clearance(self, main: (f32, f32)) -> f32 {
        let side = (self.max.0 - main.0) * 0.5;
        let bottom = (self.max.1 - main.1) * 0.5;
        let (x, y) = self.docked();
        let (w, h) = self.size();
        if x + w > self.max.0 - side - 48.
            && x < self.max.0 - side
            && y + h > self.max.1 - bottom - 48.
        {
            (self.max.1 - bottom - y).clamp(0., (main.1 - 48.).max(0.))
        } else {
            0.
        }
    }
}
impl Resize {
    fn follow(&mut self, x: f32, corner: Corner) {
        let delta = if corner.right() {
            self.start_x - x
        } else {
            x - self.start_x
        };
        self.width = (self.start_width + delta / self.count as f32).clamp(NARROWEST, WIDEST);
    }
    fn snapped(self) -> f32 {
        // Resize in 40px steps across the entire row.
        let n = self.count as f32;
        let gap = (n - 1.) * GAP;
        ((((self.width * n + gap) / 40.).round() * 40. - gap) / n).clamp(NARROWEST, WIDEST)
    }
}

impl Root {
    pub(super) fn call_camera_layout(&mut self, count: usize, max: (f32, f32)) -> Layout {
        let state = &mut self.call_cameras;
        let corner = *state.corner.get_or_insert_with(|| {
            crate::storage::get(STORE)
                .and_then(|v| Corner::from_wire(v.as_str()?))
                .unwrap_or_default()
        });
        let saved = *state.width.get_or_insert_with(|| {
            crate::storage::get(super::video_pip::STORE)
                .and_then(|v| v["pipWidths"]["1"].as_f64())
                .unwrap_or(160.) as f32
        });
        let width = state.resize.map_or(saved, |resize| resize.width);
        Layout::new(count, max, width, corner, self.vv.shown_call.0 == 0)
    }

    fn call_cameras_drag_to(&mut self, pointer: (f32, f32), layout: Layout) -> bool {
        if let Some(resize) = &mut self.call_cameras.resize {
            resize.follow(pointer.0, layout.corner);
            return true;
        }
        self.call_cameras
            .drag
            .as_mut()
            .is_some_and(|drag| drag.follow(pointer, layout.size(), layout.max))
    }

    fn call_cameras_release(&mut self, pointer: (f32, f32), max: (f32, f32)) {
        if let Some(resize) = self.call_cameras.resize.take() {
            let width = resize.snapped();
            self.call_cameras.width = Some(width);
            // Preserve the other PiP window's position and size.
            let mut stored = crate::storage::get(super::video_pip::STORE)
                .filter(|v| v.is_object())
                .unwrap_or_else(|| serde_json::json!({}));
            if !stored["pipWidths"].is_object() {
                stored["pipWidths"] = serde_json::json!({});
            }
            stored["pipWidths"]["1"] = serde_json::json!(width);
            crate::storage::set(super::video_pip::STORE, stored);
        } else if let Some(drag) = self.call_cameras.drag.take()
            && drag.dragging
        {
            let corner = settle(pointer, drag.velocity, max);
            self.call_cameras.corner = Some(corner);
            crate::storage::set(STORE, serde_json::json!(corner.wire()));
        }
    }

    pub(super) fn call_cameras_layer(
        &self,
        tiles: Vec<AnyElement>,
        layout: Layout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let max = layout.max;
        let size = layout.size();
        let docked_at = layout.docked();
        let resizing = self.call_cameras.resize.is_some();
        let corner = layout.corner;
        let origin = self.call_origin();
        let point = move |at: gpui::Point<gpui::Pixels>| {
            (f32::from(at.x) - origin.0, f32::from(at.y) - origin.1)
        };
        let handle = div()
            .id("call-cameras-resize")
            .occlude()
            .absolute()
            .size(px(20.))
            .when(corner.top(), |d| d.bottom(px(-7.)))
            .when(!corner.top(), |d| d.top(px(-7.)))
            .when(corner.right(), |d| d.left(px(-7.)))
            .when(!corner.right(), |d| d.right(px(-7.)))
            .cursor(if corner.top() == corner.right() {
                gpui::CursorStyle::ResizeUpRightDownLeft
            } else {
                gpui::CursorStyle::ResizeUpLeftDownRight
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.call_cameras.drag = None;
                    this.call_cameras.resize = Some(Resize {
                        start_x: point(event.position).0,
                        start_width: layout.tile.0,
                        width: layout.tile.0,
                        count: layout.count,
                    });
                    cx.notify();
                }),
            );
        let dragging = self.call_cameras.drag.filter(|drag| drag.dragging);
        let (target, spring) = match dragging {
            Some(drag) => (drag.at, PIP_DRAG_SPRING),
            None => (docked_at, PIP_DOCK_SPRING),
        };
        let x = super::motion::spring_from(
            super::motion::key("call-cameras:x"),
            docked_at.0,
            target.0,
            spring,
        );
        let y = super::motion::spring_from(
            super::motion::key("call-cameras:y"),
            docked_at.1,
            target.1,
            spring,
        );
        let (x, y) = if resizing {
            docked_at
        } else {
            (
                (x.max(0.)).min((max.0 - size.0).max(0.)),
                (y.max(0.)).min((max.1 - size.1).max(0.)),
            )
        };
        self.call_cameras.drawn_at.set(Some((x, y)));
        // Over the whole call while it is dragged: the pointer stays with it over the bar, and the release is no click
        // on a tile.
        let catcher = (resizing || dragging.is_some()).then(|| {
            deferred(
                div()
                    .id("call-cameras-dragging")
                    .occlude()
                    .absolute()
                    .inset_0()
                    .cursor(if resizing {
                        gpui::CursorStyle::ResizeLeftRight
                    } else {
                        gpui::CursorStyle::PointingHand
                    })
                    .on_mouse_move(
                        cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                            if event.dragging() {
                                this.call_cameras_drag_to(point(event.position), layout);
                            } else {
                                // The button was let go where nothing here heard it.
                                this.call_cameras_release(point(event.position), max);
                            }
                            cx.notify();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                            this.call_cameras_release(point(event.position), max);
                            cx.notify();
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                            this.call_cameras_release(point(event.position), max);
                            cx.notify();
                        }),
                    ),
            )
            .with_priority(1)
        });
        div()
            .absolute()
            .inset_0()
            .on_mouse_move(
                cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                    // A fast first move can already be outside the tile.
                    if event.dragging() && this.call_cameras_drag_to(point(event.position), layout)
                    {
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .id("call-cameras")
                    .touch_drag()
                    // The tile under it takes neither its clicks nor its wheel.
                    .occlude()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(size.0))
                    .h(px(size.1))
                    .flex()
                    .flex_row()
                    .gap(px(GAP))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, _| {
                            let at = this.call_cameras.drawn_at.get().unwrap_or(docked_at);
                            this.call_cameras.resize = None;
                            this.call_cameras.drag = Some(Drag::new(point(event.position), at));
                        }),
                    )
                    .on_mouse_move(
                        cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
                            // The call under it does not hear the pointer here.
                            this.voice_view_moved(cx);
                            if event.dragging()
                                && this.call_cameras_drag_to(point(event.position), layout)
                            {
                                cx.notify();
                            }
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                            this.call_cameras_release(point(event.position), max);
                            cx.notify();
                        }),
                    )
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                            this.call_cameras_release(point(event.position), max);
                            cx.notify();
                        }),
                    )
                    .children(tiles.into_iter().map(|tile| {
                        div()
                            .flex_none()
                            .rounded(px(8.))
                            .shadow(vec![super::shadow_high()])
                            .child(tile)
                    }))
                    .child(handle),
            )
            .children(catcher)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn user(id: u64) -> Candidate {
        Candidate {
            user: id,
            kind: TileKind::User,
            name: String::new(),
            video: true,
            going_live: false,
            local_video_disabled: false,
            connected: false,
        }
    }
    fn stream(id: u64) -> Candidate {
        Candidate {
            kind: TileKind::Stream,
            connected: true,
            ..user(id)
        }
    }

    #[test]
    fn focus_follows_the_owner_and_the_local_camera_only() {
        let tiles = [user(9), user(3), user(1), stream(3), stream(1)];
        let iter = || tiles.iter().map(|p| (p, false));
        assert_eq!(companions(&stream(3), iter(), Some(1)), [Some(1), Some(2)]);
        assert_eq!(companions(&user(3), iter(), Some(1)), [Some(3), Some(2)]);
        assert_eq!(companions(&stream(1), iter(), Some(1)), [None, Some(2)]);
        assert_eq!(companions(&user(1), iter(), Some(1)), [Some(4), None]);
        assert_eq!(companions(&user(9), iter(), Some(1)), [None, Some(2)]);
    }

    #[test]
    fn disabled_cameras_and_hidden_or_unwatched_shares_never_show() {
        let mut other = user(3);
        other.local_video_disabled = true;
        let mut me = user(1);
        me.local_video_disabled = true;
        let mut unjoined = stream(3);
        unjoined.connected = false;
        let tiles = [
            (other, false),
            (me, false),
            (unjoined, false),
            (stream(3), true),
        ];
        for selected in [stream(3), user(3)] {
            assert_eq!(
                companions(&selected, tiles.iter().map(|(p, h)| (p, *h)), Some(1)),
                [None, None]
            );
        }
    }

    #[test]
    fn two_cameras_sit_next_to_each_other_with_space_for_zoom() {
        let max = (1300., 875.);
        let pair = Layout::new(2, max, 160., Corner::BottomRight, true);
        assert_eq!(pair.size(), (328., 90.));
        assert_eq!(pair.docked(), (956., 715.));
        assert!(pair.zoom_clearance((1300., 731.)) >= 88.);
        let one = Layout::new(1, max, 160., Corner::TopLeft, false);
        assert_eq!(one.docked(), (16., 50.));
        assert_eq!(one.zoom_clearance(max), 0.);
    }
    #[test]
    fn the_preview_stays_inside_the_call_after_resize() {
        for &(w, h) in &[(420., 233.), (600., 500.), (1920., 1080.)] {
            for count in [1, 2] {
                let layout = Layout::new(count, (w, h), 480., Corner::BottomRight, true);
                let (width, height) = layout.size();
                assert!(width <= w - 2. * SIDE && height <= h - 139.);
                assert!(layout.tile.0 <= 480.);
            }
        }
        let mut resize = Resize {
            start_x: 820.,
            start_width: 160.,
            width: 160.,
            count: 2,
        };
        resize.follow(580., Corner::BottomRight);
        assert_eq!(resize.width, 280.);
        assert_eq!(resize.snapped(), 276.);
        resize.follow(2000., Corner::BottomRight);
        assert_eq!(resize.snapped(), 160.);
    }
    #[test]
    fn a_press_drags_only_past_three_pixels() {
        let (size, max) = ((320., 180.), (1920., 1080.));
        let mut drag = Drag::new((100., 100.), (80., 80.));
        assert!(!drag.follow((102., 102.), size, max));
        assert!(drag.follow((110., 100.), size, max));
        assert_eq!(drag.at, (90., 80.));
    }
}
