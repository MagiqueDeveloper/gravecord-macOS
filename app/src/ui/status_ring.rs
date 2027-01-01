//! A ring in the status colour around an avatar, in place of the round status dot and its cut-out. Not in the pinned
//! client: the switch "Status ring around avatars" of Settings > Gravecord, off by default.
//!
//! [`ring`] decides for every place. Avatars composed in `member_avatars.rs` get the ring in their own picture, below
//! the decoration, so it costs no draw; the few that lay the dot over a plain picture lay one box over it ([`around`])
//! where the dot is two or three. The corner keeps what no colour can say: the phone of someone on mobile and the
//! typing dots, with their cut-outs.

use super::{color, status_tokens, theme};
use crate::parity::Parity;
use gpui::{AnyElement, Rgba, div, prelude::*, px};
use std::cell::Cell;

/// The key of the switch, a setting of this computer.
pub(super) const SETTING: &str = "gravecord_status_ring";

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
}

/// Takes over the switch for the frame that starts, for the avatars drawn without the main view at hand.
pub(super) fn begin_frame(on: bool) {
    ON.set(on);
}

/// Where the ring lies, in px outwards from the avatar's edge; a negative gap starts inside of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ring {
    pub gap: f32,
    pub width: f32,
}

impl Ring {
    /// How far the ring reaches past the avatar.
    pub(super) fn reach(self) -> f32 {
        self.gap + self.width
    }
}

/// The ring of someone with `status` around an avatar whose status dot is `dot` px (module 778712's `status`, which
/// grows with the avatar). `None` while the option is off, and for an avatar without a status.
///
/// It stays inside the room a decoration has around the avatar, a tenth of its size. Offline is half as wide: it reads
/// as offline without its grey being told from the colours, and someone offline still differs from someone without a
/// status.
pub(super) fn ring(status: &str, dot: f32) -> Option<Ring> {
    if !ON.get() || status == super::member_avatars::HIDDEN_STATUS {
        return None;
    }
    let (gap, width) = match dot {
        dot if dot < 8. => (-0.5, 2.),
        dot if dot < 10. => (0.5, 1.5),
        dot if dot < 16. => (1., 2.),
        dot if dot < 24. => (2., 3.),
        _ => (3., 4.),
    };
    let width = if matches!(status, "offline" | "invisible") {
        width / 2.
    } else {
        width
    };
    Some(Ring { gap, width })
}

/// The ring's colour: the theme's own status colour where it has one, else the dot's.
pub(super) fn tint(status: &str) -> Rgba {
    let (raw, themed) = status_tokens(status);
    if super::THEME_OVERRIDES_SUSPENDED.load(std::sync::atomic::Ordering::Relaxed) {
        return color(raw);
    }
    crate::themes::color_override(themed, theme()).unwrap_or_else(|| color(raw))
}

/// The tint of a mark that stays at the corner, the phone or the typing pill: the ring's while there is one.
pub(super) fn corner_tint(status: &str, raw: &'static str) -> Rgba {
    if ON.get() { tint(status) } else { color(raw) }
}

/// The ring as a box over the round avatar it is a child of.
pub(super) fn around(status: &str, dot: f32) -> Option<AnyElement> {
    around_corners(status, dot, None)
}

/// [`around`] for an avatar whose corners have the radius `corners`; `None` is a round one.
pub(super) fn around_corners(status: &str, dot: f32, corners: Option<f32>) -> Option<AnyElement> {
    let ring = ring(status, dot)?;
    let out = px(-ring.reach());
    let place = div()
        .parity("status-ring")
        .absolute()
        .top(out)
        .left(out)
        .right(out)
        .bottom(out)
        .border(px(ring.width))
        .border_color(tint(status));
    let shaped = match corners {
        None => place.rounded_full(),
        Some(radius) if radius <= 0.5 => place,
        Some(radius) => place.rounded(px(radius + ring.reach())),
    };
    Some(shaped.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOTS: [(f32, f32); 9] = [
        (16., 6.),
        (20., 6.),
        (24., 8.),
        (32., 10.),
        (40., 12.),
        (72., 16.),
        (80., 16.),
        (96., 20.),
        (120., 24.),
    ];

    #[test]
    fn there_is_no_ring_while_the_option_is_off_nor_without_a_status() {
        for (_, dot) in DOTS {
            assert_eq!(ring("online", dot), None);
        }
        assert!(around("dnd", 10.).is_none());
        begin_frame(true);
        assert_eq!(ring(super::super::member_avatars::HIDDEN_STATUS, 10.), None);
        assert_eq!(ring("online", 10.), Some(Ring { gap: 1., width: 2. }));
        assert!(around("dnd", 10.).is_some());
        begin_frame(false);
        assert_eq!(ring("online", 10.), None);
    }

    #[test]
    fn the_ring_stays_in_the_room_of_a_decoration_and_offline_is_thinner() {
        begin_frame(true);
        for (size, dot) in DOTS {
            for status in ["online", "idle", "dnd", "streaming", "mobile"] {
                let ring = ring(status, dot).unwrap();
                assert!(
                    ring.reach() <= size / 10. + 1e-4,
                    "{size}px {status}: {ring:?}"
                );
                for unseen in ["offline", "invisible"] {
                    let thin = super::ring(unseen, dot).unwrap();
                    assert_eq!((thin.gap, thin.width), (ring.gap, ring.width / 2.));
                }
            }
        }
    }
}
