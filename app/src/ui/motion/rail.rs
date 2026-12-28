//! The server rail's motion. The pill is `item__o8_Xq` (stylesheet 441674) and Phoenix's `blob_mask/rail.rs`
//! (`0x8369a80`): opacity and shift move over `200 ms ease-out` (`@0x163b26d0`), and heights are 8px (unread),
//! 20px (hovered) and 40px (selected). When a hidden pill becomes unread (`Hidden -> Unread`), Phoenix runs
//! `PillPop` — spring `{tension: 700, friction: 26, mass: 1}` (`@0x163b0d18`) from height `0` to `8 px`
//! (`@0x15f4e610`) — and when an unread pill hides (`Unread -> Hidden`), its height shrinks toward `0` while
//! opacity fades out. The tile is `childWrapper_JJ-hgR` (stylesheet 343178): `background-color`, `color` and
//! `scale` over .15s ease-out, brand coloured and white while the item is hovered or selected.

use super::{Css, Ease, Spring, SpringConfig, animate, css, hovered, key};
use crate::ui::color;
use gpui::{AnyElement, IntoElement, ParentElement, Rgba, Styled, div, prelude::FluentBuilder, px};
use std::cell::RefCell;
use std::collections::HashMap;

/// `.full-motion .item__o8_Xq` / Phoenix `@0x163b26d0`.
const PILL: Css = css(200., Ease::EaseOut).full_motion();
/// Phoenix `PillPop` (`@0x163b0d18`): spring `{tension: 700, friction: 26, mass: 1}` on `Hidden -> Unread`.
pub const PILL_POP: SpringConfig = SpringConfig::new(700., 26.);
/// `.childWrapper_JJ-hgR`.
const TILE: Css = css(150., Ease::EaseOut);

struct PopState {
    prev: Mark,
    pop_active: bool,
    spring: Spring,
}

thread_local! {
    static POPS: RefCell<HashMap<u64, PopState>> = RefCell::new(HashMap::new());
}

/// The key the hover probe of a rail row is stored under.
pub(in crate::ui) fn hover_key(row: &str) -> u64 {
    key(&("rail-row", row))
}

/// What a rail row shows at its left edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Mark {
    Hidden,
    Unread,
    Hovered,
    Selected,
}

impl Mark {
    /// The pill's classes: `selected` wins over `hovered`, which wins over the unread dot.
    pub(in crate::ui) fn of(selected: bool, hovered: bool, unread: bool) -> Self {
        if selected {
            Mark::Selected
        } else if hovered {
            Mark::Hovered
        } else if unread {
            Mark::Unread
        } else {
            Mark::Hidden
        }
    }

    /// (height, opacity, translateX) of the item in this state.
    pub(in crate::ui) fn target(self) -> [f64; 4] {
        match self {
            Mark::Hidden => [8., 0., -4., 0.],
            Mark::Unread => [8., 1., 0., 0.],
            Mark::Hovered => [20., 1., 0., 0.],
            Mark::Selected => [40., 1., 0., 0.],
        }
    }
}

/// Computes `(height, opacity, shift)` for the pill of `row` in state `mark` (`blob_mask/rail.rs`, `0x8369a80`).
pub(in crate::ui) fn pill_pose(row: &str, mark: Mark) -> (f32, f32, f32) {
    let now = super::now();
    let instant = super::reduced() || !super::window_active();
    let k = key(&("rail-pill", row));

    let (pop_height, was_popping) = POPS.with(|pops| {
        let mut pops = pops.borrow_mut();
        let state = pops.entry(k).or_insert_with(|| PopState {
            prev: mark,
            pop_active: false,
            spring: Spring::new(PILL_POP, 8., now),
        });
        match (state.prev, mark) {
            (Mark::Hidden, Mark::Unread) => {
                state.pop_active = true;
                state.prev = mark;
                if instant {
                    state.spring.snap(8., now);
                } else {
                    state.spring = Spring::new(PILL_POP, 0., now);
                    state.spring.retarget(8., now);
                }
            }
            (Mark::Unread, Mark::Hidden) => {
                state.pop_active = true;
                state.prev = mark;
            }
            (prev, curr) if prev != curr => {
                state.pop_active = false;
                state.prev = curr;
            }
            _ => {}
        }
        if mark == Mark::Unread && state.pop_active {
            if instant {
                state.spring.snap(8., now);
            } else {
                state.spring.step_to(now);
            }
            if !state.spring.is_done() {
                super::keep_animating();
            }
            (Some((state.spring.position() as f32).max(0.)), true)
        } else {
            (None, state.pop_active)
        }
    });

    // Opacity & shift follow `200 ms ease-out` (`@0x163b26d0`).
    let op_target = if mark == Mark::Hidden { 0. } else { 1. };
    let [_, opacity, _, _] = animate(key(&("rail-pill-op", row)), [0., op_target, 0., 0.], PILL);
    let opacity = opacity as f32;
    let shift = (1. - opacity) * -4.;

    // Height target (`0x836a1b6..0x836a1e1`): shrinks to 0 while an unread pill fades out.
    let (height_target, height_css) = if mark == Mark::Hidden && was_popping {
        if opacity > 0.01 {
            (0., PILL)
        } else {
            (8., css(0., Ease::Linear))
        }
    } else {
        (mark.target()[0], PILL)
    };
    let eased_height = super::value(key(&("rail-pill-h", row)), height_target as f32, height_css);
    let height = pop_height.unwrap_or(eased_height).max(0.);
    (height, opacity, shift)
}

/// `.item__o8_Xq` writes its corner as `0 4px 4px 0`, not as `--radius-xs`, so a theme's value for that variable
/// leaves the pill alone. An important rule on every box does change it.
fn pill_radius(radii: dc_themes::ThemeRadii) -> f32 {
    radii.universal.unwrap_or(4.)
}

/// The pill of the row named `row`, drawn at its current point in the transition. The row is 40px high; the pill
/// sits in an 8px wide box clipped at the row's left edge, so only its right half (4px) shows.
pub(in crate::ui) fn pill(row: &str, selected: bool, unread: bool) -> AnyElement {
    let mark = Mark::of(selected, hovered(hover_key(row)), unread);
    let (height, opacity, shift) = pill_pose(row, mark);
    if let Some(rail) = crate::ui::horizontal_rail() {
        return crate::ui::rail_folders::marker(height)
            .top(px(if rail.bottom {
                -16. + shift
            } else {
                52. - shift
            }))
            .bg(color("--text-strong"))
            .opacity(opacity)
            .into_any_element();
    }
    // A floating-panel theme can move the mark off the edge, inside the 8px box official clips it to.
    let moved = crate::ui::theme_layout().and_then(|layout| layout.shell.rail_pill);
    let mark = div()
        .absolute()
        .top(px((40. - height) / 2.))
        .h(px(height))
        .bg(color("--text-strong"))
        .opacity(opacity);
    let (box_width, mark) = match moved {
        Some(place) => (
            8.,
            mark.left(px(place.left + shift))
                .w(px(place.width))
                .map(|mark| match place.radius {
                    Some(radius) => mark.rounded(px(radius)),
                    None => mark.rounded_r(px(4.)),
                }),
        ),
        None => (
            4.,
            mark.left(px(shift))
                .w(px(4.))
                .rounded_r(px(pill_radius(crate::ui::theme_radii()))),
        ),
    };
    div()
        .absolute()
        .left(px(0.))
        .top(px(0.))
        .w(px(box_width))
        .h(px(40.))
        .overflow_hidden()
        .child(mark)
        .into_any_element()
}

/// The resting background of a tile without a picture: `.circleIconButton_g8YUxD`, `.childWrapperNoHoverBg_JJ-hgR` and
/// `.folderPreviewWrapper_RTMSuZ` are `--background-mod-subtle`, and `--background-mod-strong` under
/// `.custom-theme-background`.
pub(in crate::ui) fn tile_token() -> &'static str {
    tile_token_under(crate::ui::settings::client_theme::active().is_some())
}

fn tile_token_under(colour_theme: bool) -> &'static str {
    if colour_theme {
        "--background-mod-strong"
    } else {
        "--background-mod-subtle"
    }
}

/// The tile's background while the row is hovered or selected (`.wrapper:hover .childWrapper`), moving between
/// `rest` and `--background-brand` over .15s.
pub(in crate::ui) fn tile_background(row: &str, selected: bool, rest: &str) -> Rgba {
    let lit = selected || hovered(hover_key(row));
    super::color(
        key(&("rail-tile-bg", row)),
        color(if lit { "--background-brand" } else { rest }),
        TILE,
    )
}

/// The same for the tile's glyph or letters (`--text-default` to `--white`).
pub(in crate::ui) fn tile_foreground(row: &str, selected: bool) -> Rgba {
    let lit = selected || hovered(hover_key(row));
    super::color(
        key(&("rail-tile-fg", row)),
        color(if lit { "--white" } else { "--text-default" }),
        TILE,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_beats_hovered_beats_unread() {
        assert_eq!(Mark::of(true, true, true), Mark::Selected);
        assert_eq!(Mark::of(false, true, true), Mark::Hovered);
        assert_eq!(Mark::of(false, false, true), Mark::Unread);
        assert_eq!(Mark::of(false, false, false), Mark::Hidden);
    }

    #[test]
    fn the_pill_heights_are_the_stylesheets() {
        assert_eq!(Mark::Unread.target()[0], 8.);
        assert_eq!(Mark::Hovered.target()[0], 20.);
        assert_eq!(Mark::Selected.target()[0], 40.);
        // Hidden: transparent and a whole 4px left of its place.
        assert_eq!(Mark::Hidden.target()[1..3], [0., -4.]);
    }

    #[test]
    fn a_themes_radius_variables_leave_the_pill_alone() {
        let mut radii = dc_themes::ThemeRadii {
            xs: Some(1.),
            ..Default::default()
        };
        assert_eq!(pill_radius(radii), 4.);
        radii.universal = Some(0.);
        assert_eq!(pill_radius(radii), 0.);
    }

    #[test]
    fn a_colour_theme_gives_the_bare_tiles_the_stronger_layer() {
        assert_eq!(tile_token_under(false), "--background-mod-subtle");
        assert_eq!(tile_token_under(true), "--background-mod-strong");
    }

    #[test]
    fn hovering_a_hidden_pill_runs_for_200ms_ease_out() {
        super::super::reset_for_tests();
        super::super::freeze(Some(0.));
        super::super::begin_frame(false);
        let k = key("p");
        animate(k, Mark::Hidden.target(), PILL);
        super::super::freeze(Some(100.));
        super::super::begin_frame(false);
        let at = animate(k, Mark::Hovered.target(), PILL);
        assert_eq!(at, Mark::Hidden.target());
        super::super::freeze(Some(200.));
        super::super::begin_frame(false);
        let eased = Ease::EaseOut.apply(0.5);
        let at = animate(k, Mark::Hovered.target(), PILL);
        assert!((at[0] - (8. + 12. * eased)).abs() < 1e-9);
        assert!((at[1] - eased).abs() < 1e-9);
        assert!((at[2] - (-4. + 4. * eased)).abs() < 1e-9);
    }

    #[test]
    fn hidden_to_unread_pops_height_from_zero_on_the_700_26_spring() {
        POPS.with(|pops| pops.borrow_mut().clear());
        super::super::reset_for_tests();
        super::super::set_window_active(true);
        super::super::freeze(Some(0.));
        super::super::begin_frame(false);
        assert_eq!(pill_pose("g1", Mark::Hidden), (8., 0., -4.));

        // Transition Hidden -> Unread pops height from 0 -> 8 on (700, 26).
        super::super::freeze(Some(100.));
        super::super::begin_frame(false);
        let (h0, _, _) = pill_pose("g1", Mark::Unread);
        assert_eq!(h0, 0.);
        assert!(super::super::is_active());

        super::super::freeze(Some(140.));
        super::super::begin_frame(false);
        let (hmid, _, _) = pill_pose("g1", Mark::Unread);
        assert!(hmid > 3. && hmid < 10., "{hmid}");

        super::super::freeze(Some(2000.));
        super::super::begin_frame(false);
        let (hend, op_end, shift_end) = pill_pose("g1", Mark::Unread);
        assert!((hend - 8.).abs() < 0.05, "{hend}");
        assert_eq!(op_end, 1.);
        assert_eq!(shift_end, 0.);
        assert!(!super::super::is_active());
    }
}
