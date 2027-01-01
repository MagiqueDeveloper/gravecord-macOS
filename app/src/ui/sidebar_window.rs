//! The channel list of a server builds only the rows near the view. The rows far from it take one empty box of
//! the height the list's own bookkeeping gives them (the same figures place the unread bars and scroll a channel
//! into view). The bookkeeping rounds lengths to device pixels as the layout does, and every row that is laid out is
//! measured: one that came out at another height is booked with it from then on.
//!
//! The keyboard still reaches every row: in keyboard mode a row that is left out keeps its focus stop in its place,
//! and the one that has focus is built wherever it is.

use super::{Root, keyboard, regions, sidebar_sections};
use dc_state::{Channel, ChannelKind, Id};
use gpui::{AnyElement, Bounds, Context, IntoElement, Pixels, Point, Styled, Window, div, px};
use std::collections::HashMap;

/// Device pixels to a logical one. The layout rounds every given length to whole device pixels, so at 125% a row of 34
/// takes 33.6.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Grid(f32);

impl Default for Grid {
    fn default() -> Self {
        Self(1.)
    }
}

impl Grid {
    pub(super) fn new(scale: f32) -> Self {
        Self(if scale > 0. { scale } else { 1. })
    }

    /// `length` as the layout takes it (halves go down).
    pub(super) fn snap(self, length: f32) -> f32 {
        (length * self.0 - 0.5).ceil().max(0.) / self.0
    }
}

/// A line of the list: a channel, or what a section adds (its kind, and the category it names).
pub(super) type Key = (u8, Id);

pub(super) fn key_of(item: &sidebar_sections::Item) -> Key {
    use sidebar_sections::{Extra, Item};
    match item {
        Item::Row(row) => (0, row.id),
        Item::Extra(Extra::SuggestedHeader) => (1, 0),
        Item::Extra(Extra::Divider) => (2, 0),
        Item::Extra(Extra::UncategorizedGap) => (3, 0),
        Item::Extra(Extra::VoiceGap) => (4, 0),
        Item::Extra(Extra::ActiveNow) => (5, 0),
        Item::Extra(Extra::VoiceCategory(row)) => (6, row.id),
        Item::Extra(Extra::VoiceButton) => (7, 0),
    }
}

/// A line that was built: which of the list's children it is, and the height the bookkeeping gave it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Built {
    pub key: Key,
    /// Its first child and the one after its last.
    pub first: usize,
    pub end: usize,
    pub booked: f32,
}

/// What one frame builds of the list. Its first child is an empty one at the top of the rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Frame {
    /// Where the bookkeeping has the top of the rows.
    pub top: f32,
    pub built: Vec<Built>,
    /// The empty boxes, as children of the list.
    pub gaps: Vec<usize>,
}

impl Frame {
    /// Whether one of the empty boxes shows in `from..to`; `spans` are the tops and bottoms of the children.
    fn shows_a_gap(&self, spans: &[(f32, f32)], from: f32, to: f32) -> bool {
        self.gaps
            .iter()
            .filter_map(|gap| spans.get(*gap))
            .any(|(top, bottom)| *bottom > from + 1. && *top < to - 1.)
    }
}

/// What was measured of one server's channel list.
#[derive(Clone, Debug, Default)]
pub(super) struct Heights {
    list: Option<(Id, u8, Grid)>,
    grid: Grid,
    pointer: Point<Pixels>,
    /// How far below its booked place the top of the rows is.
    top: f32,
    /// How much higher than booked the lines are that did not come out as booked.
    off: HashMap<Key, f32>,
    /// Frames in a row that showed an empty box.
    gaps: u8,
    /// The channel rows of the last frame, and those of them with their icons.
    #[cfg(all(test, feature = "capture"))]
    pub(super) rows: (usize, usize),
}

impl Heights {
    /// Before the list is built: the window's pixels and where the pointer is.
    pub(super) fn look(&mut self, grid: Grid, pointer: Point<Pixels>) {
        self.grid = grid;
        self.pointer = pointer;
    }

    /// The list of `guild` is built next. What was measured of another one, or at another density or scale, goes.
    pub(super) fn begin(&mut self, guild: Id, density: u8) {
        let list = Some((guild, density, self.grid));
        if self.list != list {
            self.list = list;
            self.top = 0.;
            self.off.clear();
            self.gaps = 0;
        }
    }

    pub(super) fn grid(&self) -> Grid {
        self.grid
    }

    pub(super) fn pointer(&self) -> Point<Pixels> {
        self.pointer
    }

    /// The top of the rows, booked at `top`.
    pub(super) fn top(&self, top: f32) -> f32 {
        top + self.top
    }

    /// The height of a line, booked at `booked`.
    pub(super) fn height(&self, key: Key, booked: f32) -> f32 {
        booked + self.off.get(&key).copied().unwrap_or(0.)
    }

    /// Takes over what `frame` laid out: `spans` are the tops and bottoms of the list's children, in the scrolled
    /// content. Returns how far this moves the booked top of the channel `held`.
    fn learn(&mut self, frame: &Frame, spans: &[(f32, f32)], held: Option<Id>) -> f32 {
        let mut moved = 0.;
        let mut held_by = None;
        if let Some((top, _)) = spans.first() {
            // Places are rounded to device pixels against the scroll offset, so only more than that is a difference.
            let top = top - frame.top;
            if (top - self.top).abs() > 1.5 / self.grid.0 {
                moved += top - self.top;
                self.top = top;
            }
        }
        for line in &frame.built {
            if held.is_some_and(|held| line.key == (0, held)) {
                held_by = Some(moved);
            }
            let (Some((_, above)), Some((_, bottom))) =
                (spans.get(line.first - 1), spans.get(line.end - 1))
            else {
                continue;
            };
            let off = bottom - above - line.booked;
            let known = self.off.get(&line.key).copied().unwrap_or(0.);
            if (off - known).abs() < 0.05 {
                continue;
            }
            #[cfg(feature = "capture")]
            crate::perf::tally("sidebar_row_measured");
            moved += off - known;
            if off.abs() < 0.05 {
                self.off.remove(&line.key);
            } else {
                self.off.insert(line.key, off);
            }
        }
        held_by.unwrap_or(0.)
    }

    /// Whether a frame that showed an empty box is worth another one: not when the last ones changed nothing.
    fn again(&mut self, gap: bool) -> bool {
        self.gaps = if gap { self.gaps.saturating_add(1) } else { 0 };
        gap && self.gaps < 4
    }

    /// Every line came out as high as it was booked.
    #[cfg(all(test, feature = "capture"))]
    pub(super) fn is_exact(&self) -> bool {
        self.off.is_empty()
    }
}

/// The rows to build, in the list's content: the view and a quarter of it on either side, at least three rows of
/// `row` each.
pub(super) fn near_span(scrolled: f32, view: f32, row: f32) -> (f32, f32) {
    let around = (view / 4.).max(row * 3.);
    (scrolled - around, scrolled + view + around)
}

/// The group the arrow keys move through the rows in.
pub(super) const STOPS: &str = "channels";

/// The key of the focus stop of a channel's row.
pub(super) fn stop_key(row: &Channel) -> String {
    if row.kind == ChannelKind::Category {
        format!("category-{}", row.id)
    } else {
        format!("channel-row-{}", row.id)
    }
}

/// Whether a row of `height` at `top` lies outside `near` (nothing does when there is none).
pub(super) fn is_far(near: Option<(f32, f32)>, top: f32, height: f32) -> bool {
    near.is_some_and(|(from, to)| top + height < from || top > to)
}

impl Root {
    /// The focus stop of a row that is not built, as an empty box of its `height`: every row's in keyboard mode, and
    /// at any time that of the selected channel, which is where Tab enters the list.
    pub(super) fn sidebar_stop_left_out(
        &self,
        row: &Channel,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let selected = row.kind != ChannelKind::Category && self.channel_row_selected(row.id);
        (selected || self.keyboard_mode()).then(|| {
            self.group_stop(
                div().flex_none().h(px(height)),
                STOPS,
                keyboard::Nav::List,
                &stop_key(row),
                selected,
                cx,
            )
            .into_any_element()
        })
    }

    /// After the channel list was laid out: `bounds` are its children. The rows are booked as they came out, and the
    /// list is built again when an empty box shows in the view.
    pub(super) fn sidebar_laid_out(
        &self,
        frame: &Frame,
        bounds: &[Bounds<Pixels>],
        window: &Window,
    ) {
        let handle = &self.sidebar_scroll.handle;
        let view = handle.bounds();
        let content = view.top() + handle.offset().y;
        let spans: Vec<(f32, f32)> = bounds
            .iter()
            .map(|child| {
                (
                    f32::from(child.top() - content),
                    f32::from(child.bottom() - content),
                )
            })
            .collect();
        let mut heights = self.sidebar_window.borrow_mut();
        let anchor = self.sidebar_anchor.get();
        let moved = heights.learn(frame, &spans, anchor.map(|anchor| anchor.row()));
        self.sidebar_anchor
            .set(anchor.map(|anchor| anchor.booked_lower(moved)));
        let from = -f32::from(handle.offset().y);
        let gap = frame.shows_a_gap(&spans, from, from + f32::from(view.size.height));
        if heights.again(gap) {
            window.on_next_frame(|_, cx| {
                if !regions::wake_kinds(cx, &[regions::Kind::Sidebar]) {
                    regions::notify_root(cx);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_are_rounded_as_the_layout_rounds_them() {
        assert_eq!(Grid::new(1.).snap(34.), 34.);
        // 42.5 device pixels at 125%: the half goes down.
        assert_eq!(Grid::new(1.25).snap(34.), 33.6);
        assert_eq!(Grid::new(1.5).snap(34.), 34.);
        assert_eq!(Grid::new(1.75).snap(34.), 59. / 1.75);
        assert_eq!(Grid::new(1.25).snap(0.), 0.);
        assert_eq!(Grid::new(0.).snap(12.), 12.);
    }

    /// Three lines of 24, 34 and 34 at 100, of which the middle one came out 6 higher.
    fn frame() -> (Frame, [(f32, f32); 5]) {
        let line = |id, first, booked| Built {
            key: (0, id),
            first,
            end: first + 1,
            booked,
        };
        let frame = Frame {
            top: 100.,
            built: vec![line(1, 1, 24.), line(2, 2, 34.), line(3, 3, 34.)],
            gaps: vec![4],
        };
        let spans = [
            (100., 100.),
            (100., 124.),
            (124., 164.),
            (164., 198.),
            (198., 900.),
        ];
        (frame, spans)
    }

    #[test]
    fn a_row_is_booked_at_the_height_it_was_laid_out_at() {
        let mut heights = Heights::default();
        heights.begin(7, 1);
        let (frame, spans) = frame();
        // The row held in view is under the one that came out higher: the books have it 6 lower from now on.
        assert_eq!(heights.learn(&frame, &spans, Some(3)), 6.);
        assert_eq!(heights.height((0, 1), 24.), 24.);
        assert_eq!(heights.height((0, 2), 34.), 40.);
        assert_eq!(heights.top(100.), 100.);
        // Laid out the same again, nothing moves.
        assert_eq!(heights.learn(&frame, &spans, Some(3)), 0.);
        // A row above it that was not booked right leaves the rows over it where they are.
        heights.off.clear();
        assert_eq!(heights.learn(&frame, &spans, Some(2)), 0.);
        // It comes out as booked after all.
        let spans = [(100., 100.), (100., 124.), (124., 158.), (158., 192.)];
        assert_eq!(heights.learn(&frame, &spans, Some(3)), -6.);
        assert!(heights.off.is_empty());
        // Another server, density or scale starts over.
        heights.off.insert((0, 2), 6.);
        heights.begin(7, 1);
        assert_eq!(heights.off.len(), 1);
        heights.begin(7, 2);
        assert!(heights.off.is_empty());
    }

    #[test]
    fn the_top_of_the_rows_follows_what_is_above_them() {
        let mut heights = Heights::default();
        heights.begin(7, 1);
        let (mut frame, spans) = frame();
        frame.top = 92.;
        frame.built.clear();
        // What stands above the rows is 8 higher than booked.
        heights.learn(&frame, &spans, None);
        assert_eq!(heights.top(92.), 100.);
        // Less than a pixel is the rounding of the scroll offset.
        heights.learn(&frame, &[(100.6, 100.6)], None);
        assert_eq!(heights.top(92.), 100.);
    }

    #[test]
    fn an_empty_box_in_view_is_seen_and_not_waited_for_forever() {
        let (frame, spans) = frame();
        assert!(!frame.shows_a_gap(&spans, 0., 198.));
        assert!(frame.shows_a_gap(&spans, 0., 300.));
        assert!(!frame.shows_a_gap(&spans, 900., 1200.));
        let mut heights = Heights::default();
        let asked = (0..9).filter(|_| heights.again(true)).count();
        assert_eq!(asked, 3);
        assert!(!heights.again(false));
        assert!(heights.again(true));
    }

    #[test]
    fn rows_within_a_quarter_of_the_view_are_near() {
        let near = Some(near_span(1000., 600., 34.));
        assert_eq!(near, Some((850., 1750.)));
        assert!(is_far(near, 800., 34.));
        assert!(!is_far(near, 830., 34.));
        assert!(!is_far(near, 1750., 34.));
        assert!(is_far(near, 1751., 34.));
        assert!(!is_far(None, 9000., 34.));
        // A low window keeps three rows.
        assert_eq!(near_span(0., 200., 34.), (-102., 302.));
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::super::watched::{GUILD, in_a_guild, settle};
    use super::*;
    use gpui::{
        Entity, Modifiers, ScrollDelta, ScrollEvent, VisualContext, VisualTestContext, point, px,
    };
    use serde_json::{Value, json};

    const FIRST: Id = 1000;
    const CHANNELS: Id = 240;

    /// Categories of text and voice channels in turns, and at the end of the list a channel of each kind.
    fn channels() -> Value {
        (0..CHANNELS)
            .map(|n| {
                let kind = match n % 12 {
                    0 => 4,
                    6..12 => 2,
                    _ => 0,
                };
                let mut channel = json!({
                    "id": (FIRST + n).to_string(), "type": kind, "name": format!("c{n}"), "position": n,
                });
                if kind != 4 {
                    channel["parent_id"] = (FIRST + n / 12 * 12).to_string().into();
                }
                channel
            })
            .collect()
    }

    /// A person joins the first voice channel of every category among the first `among` channels.
    fn fill(root: &Entity<Root>, among: Id, cx: &mut VisualTestContext) {
        root.update(cx, |root, cx| {
            for n in (6..among).step_by(12) {
                let user = (5000 + n).to_string();
                root.stores.dispatch(
                    "VOICE_STATE_UPDATE",
                    &json!({
                        "guild_id": GUILD.to_string(), "channel_id": (FIRST + n).to_string(),
                        "user_id": user, "session_id": user,
                        "member": {"user": {"id": user, "username": format!("p{n}")}, "roles": []},
                    }),
                );
            }
            cx.notify();
        });
        settle(cx);
    }

    fn rows(root: &Entity<Root>, cx: &mut VisualTestContext) -> (usize, usize) {
        root.read_with(cx, |root, _| root.sidebar_window.borrow().rows)
    }

    fn scroll(root: &Entity<Root>, by: f32, cx: &mut VisualTestContext) {
        let list = root.read_with(cx, |root, _| root.sidebar_scroll.handle.bounds());
        cx.simulate_event(ScrollEvent {
            position: list.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-by))),
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// Where the row of `channel` was laid out, if it was built.
    fn row(root: &Entity<Root>, channel: Id, cx: &mut VisualTestContext) -> Option<f32> {
        let key = format!("stop-category-{channel}");
        root.update(cx, |root, cx| {
            root.tip_anchors.borrow_mut().clear();
            cx.notify();
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            let anchors = root.tip_anchors.borrow();
            anchors.get(key.as_str()).map(|row| f32::from(row.top()))
        })
    }

    /// At every scale the list builds the rows near the view and no others, voice channels with and without people
    /// too, and what it books for the rest is what they take: at 125% each row is rounded to device pixels.
    #[test]
    fn only_the_rows_near_the_view_are_built_at_every_scale() {
        in_a_guild(channels(), |root, cx, _| {
            fill(root, CHANNELS, cx);
            let window = cx.window_handle();
            for scale in [1., 1.25, 1.5, 1.75, 2.] {
                cx.simulate_window_scale_factor_change(window, scale);
                settle(cx);
                root.update(cx, |root, cx| {
                    root.sidebar_scroll.handle.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                });
                settle(cx);
                for _ in 0..60 {
                    scroll(root, 170., cx);
                    let (built, _) = rows(root, cx);
                    assert!((8..=34).contains(&built), "{built} rows at {scale}");
                    root.read_with(cx, |root, _| {
                        assert!(root.sidebar_window.borrow().is_exact(), "the books at {scale}");
                    });
                }
                // The list is at its end, as high as its books say.
                root.read_with(cx, |root, _| {
                    let handle = &root.sidebar_scroll.handle;
                    let (offset, max) = (-handle.offset().y, handle.max_offset().y);
                    assert!(max > px(6000.), "{max:?}");
                    assert!((offset - max).abs() < px(1.), "{offset:?} of {max:?}");
                });
            }
        });
    }

    /// The banner over the list shrinks as far as the list scrolls: not at all over a list that fits.
    #[test]
    fn the_banner_stays_over_a_list_that_does_not_scroll() {
        for (channels, shrinks) in [
            (json!([{"id": "1000", "type": 0, "name": "only", "position": 0}]), false),
            (channels(), true),
        ] {
            in_a_guild(channels, move |root, cx, _| {
                root.update(cx, |root, cx| {
                    root.stores.dispatch(
                        "GUILD_UPDATE",
                        &json!({"id": GUILD.to_string(), "name": "server", "banner": "hash"}),
                    );
                    cx.notify();
                });
                settle(cx);
                let height = |cx: &mut VisualTestContext| {
                    f32::from(cx.debug_bounds("guild-banner").expect("the banner").size.height)
                };
                assert_eq!(height(cx), 130.);
                scroll(root, 40., cx);
                assert_eq!(height(cx), if shrinks { 90. } else { 130. });
            });
        }
    }

    /// A server whose open channel is far down its list shows that channel in the first frame, and builds no more
    /// rows for it.
    #[test]
    fn a_channel_far_down_is_in_view_without_building_every_row() {
        in_a_guild(channels(), |root, cx, _| {
            let last = FIRST + CHANNELS - 1;
            root.update(cx, |root, cx| {
                root.pending_sidebar_scroll_channel.set(Some(last));
                cx.notify();
            });
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!(root.pending_sidebar_scroll_channel.get(), None);
                let handle = &root.sidebar_scroll.handle;
                assert!((-handle.offset().y - handle.max_offset().y).abs() < px(1.));
            });
            let (built, _) = rows(root, cx);
            assert!((8..=34).contains(&built), "{built} rows");
        });
    }

    /// People who join a voice channel above the view, whose row is not built, leave the rows in view where they are.
    #[test]
    fn the_rows_in_view_stay_when_a_channel_above_fills() {
        in_a_guild(channels(), |root, cx, _| {
            scroll(root, 4000., cx);
            settle(cx);
            // A category in view.
            let seen = (0..CHANNELS)
                .step_by(12)
                .map(|n| FIRST + n)
                .find_map(|id| Some((id, row(root, id, cx).filter(|top| *top > 200.)?)));
            let (category, top) = seen.expect("a category is in view");
            fill(root, 48, cx);
            let after = row(root, category, cx).expect("still in view");
            assert!((after - top).abs() <= 1., "{top} {after}");
        });
    }

    /// The keyboard finds every row of the list, and that builds no more rows than the one it is on.
    #[test]
    fn the_keyboard_reaches_the_rows_that_are_not_built() {
        in_a_guild(channels(), |root, cx, _| {
            let stops = |root: &Entity<Root>, cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| root.keys.stops.count(STOPS))
            };
            // The open channel is at the top. Out of view, it is still where Tab goes.
            scroll(root, 4000., cx);
            settle(cx);
            let open = root.update(cx, |root, cx| {
                root.stop(&format!("channel-row-{}", FIRST + 1), cx)
            });
            root.read_with(cx, |root, _| {
                assert!(root.keys.stops.in_group(STOPS, &open));
            });
            let (built, _) = rows(root, cx);
            assert_eq!(stops(root, cx), built + 1);

            root.update(cx, |root, cx| {
                root.keys.keyboard_modality = true;
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(stops(root, cx) as Id, CHANNELS);
            assert_eq!(rows(root, cx).0, built);
            // A category at the end of the list takes focus, and is built.
            let category = FIRST + CHANNELS - 12;
            assert_eq!(row(root, category, cx), None);
            let handle = root.update(cx, |root, cx| {
                root.stop(&format!("category-{category}"), cx)
            });
            cx.update(|window, cx| window.focus(&handle, cx));
            assert!(row(root, category, cx).is_some());
            assert_eq!(rows(root, cx).0, built + 1);
            assert_eq!(stops(root, cx) as Id, CHANNELS);
        });
    }

    /// The icons of a row are built where the pointer is, and only there.
    #[test]
    fn only_the_rows_at_the_pointer_have_icons() {
        in_a_guild(channels(), |root, cx, _| {
            cx.simulate_mouse_move(point(px(900.), px(400.)), None, Modifiers::none());
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert_eq!(rows(root, cx).1, 0, "the pointer is elsewhere");
            let list = root.read_with(cx, |root, _| root.sidebar_scroll.handle.bounds());
            cx.simulate_mouse_move(list.center(), None, Modifiers::none());
            cx.run_until_parked();
            let (_, icons) = rows(root, cx);
            assert!((1..=5).contains(&icons), "{icons} rows with icons");
        });
    }
}
