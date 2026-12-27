//! What `color` answered on this thread since its inputs last changed.
//!
//! One element asks for several colours and a frame has thousands of elements, but only a few hundred names are in use
//! and what a name resolves to moves only with the look: the palette, the CSS theme, the colour theme, the contrast,
//! the saturation or a plugin's setting. [`Look`] holds the marks of all of them.

use gpui::Rgba;
use std::cell::RefCell;

/// Every input of `color` besides the name. Two equal looks resolve every name alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Look {
    /// `themes::generation`, and whether a CSS theme is active for this thread.
    pub css: (u64, bool),
    /// `settings::client_theme::look`: the colour theme and its edits.
    pub colour_theme: (usize, usize),
    /// `plugins::revision`.
    pub plugins: u64,
    pub palette: dc_tokens::Theme,
    pub high_contrast: bool,
    /// The bits of the saturation factor.
    pub saturation: u32,
}

/// Enough for the names a frame uses; two names of one slot take turns.
const SLOTS: usize = 256;

/// A name, its colour, and whether a plugin acted to give it.
type Slot = Option<(&'static str, Rgba, bool)>;

struct Memo {
    look: Option<Look>,
    /// Empty until the first colour is kept.
    slots: Vec<Slot>,
}

thread_local! {
    static MEMO: RefCell<Memo> = const { RefCell::new(Memo { look: None, slots: Vec::new() }) };
}

/// Names share their beginnings and often their ends, so all of the name but a short beginning goes in.
fn slot_of(name: &str) -> usize {
    let bytes = name.as_bytes();
    let mut mixed = bytes.len() as u64;
    for word in bytes.as_rchunks().1 {
        mixed = (mixed.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    (mixed >> 56) as usize % SLOTS
}

/// The colour of `name` under `look`: the one kept from an earlier call, or `resolve`'s, which says whether a plugin
/// acted to give it. `known` gives the palette's own copy of the name, which is what is kept; a name it has not is
/// resolved each time. Beside it, whether a plugin gave a kept colour: it was not asked, so nothing counted it.
pub(super) fn get(
    look: Look,
    name: &str,
    known: impl FnOnce(&str) -> Option<&'static str>,
    resolve: impl FnOnce() -> (Rgba, bool),
) -> (Rgba, bool) {
    let slot = slot_of(name);
    let kept = MEMO.with_borrow(|memo| match memo.slots.get(slot) {
        Some(Some((kept, colour, acted))) if memo.look == Some(look) && *kept == name => {
            Some((*colour, *acted))
        }
        _ => None,
    });
    if let Some(kept) = kept {
        return kept;
    }
    let (colour, acted) = resolve();
    if let Some(name) = known(name) {
        MEMO.with_borrow_mut(|memo| {
            if memo.look != Some(look) {
                memo.look = Some(look);
                memo.slots.clear();
                memo.slots.resize(SLOTS, None);
            }
            if let Some(kept) = memo.slots.get_mut(slot) {
                *kept = Some((name, colour, acted));
            }
        });
    }
    (colour, false)
}

#[cfg(test)]
mod tests {
    use super::super::{color, resolve_color, set_theme, settings::client_theme};
    use super::{Look, get};
    use dc_tokens::Theme;
    use gpui::rgba;

    /// `color` against [`resolve_color`], which works every colour out: over every name of the palette, in and out of
    /// order, while each thing it is made from changes, with the plugin effects each counts. Another test may move the
    /// shared ones in between, so a name is judged only when it resolves alike before and after.
    #[test]
    fn a_kept_colour_is_the_one_the_look_gives() {
        let names: Vec<&str> = Theme::Darker.all().iter().map(|(name, _)| *name).collect();
        let mut seed: u64 = std::env::var("COLOR_SEED").ok().and_then(|seed| seed.parse().ok()).unwrap_or(7);
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let counted = |ask: fn(&str) -> gpui::Rgba, name: &str| {
            let acted = crate::plugins::acted();
            let colour = ask(name);
            (colour, crate::plugins::acted() - acted)
        };
        let judge = |name: &str| {
            for _ in 0..1000 {
                let before = counted(resolve_color, name);
                let kept = counted(color, name);
                if before == counted(resolve_color, name) {
                    assert_eq!(kept, before, "{name}");
                    return;
                }
            }
            panic!("the look never rests");
        };
        let sheets = [
            ":root { --background-base-low: #123456; --text-default: hotpink; }",
            ".theme-dark { --blurple-36: #00ff00; } body { background: linear-gradient(red, blue); }",
        ];
        for sheet in [None, Some(sheets[0]), Some(sheets[1]), None] {
            let _css = sheet.map(crate::themes::TestQuickCssGuard::install);
            for round in 0..40 {
                match random(5) {
                    0 => set_theme([Theme::Dark, Theme::Light, Theme::Darker, Theme::Midnight][random(4)]),
                    1 => client_theme::set_high_contrast_for_test(random(2) == 0),
                    2 => crate::plugins::update(|state| state.set_enabled("ClientTheme", random(2) == 0)),
                    3 => crate::plugins::update(|state| {
                        let tint = ["ff0000", "00ff88", "313338"][random(3)];
                        state.set_value("ClientTheme", "color", &serde_json::Value::from(tint));
                    }),
                    _ => {}
                }
                for _ in 0..200 {
                    let name = names[random(names.len())];
                    judge(name);
                    judge(name);
                }
                if round % 8 == 0 {
                    names.iter().for_each(|name| judge(name));
                }
            }
        }
        crate::plugins::update(|state| state.set_enabled("ClientTheme", false));
        client_theme::set_high_contrast_for_test(false);
        set_theme(Theme::Darker);
    }

    /// Whatever part of the look changes, a kept colour is not used again.
    #[test]
    fn every_part_of_the_look_counts() {
        let look = Look {
            css: (1, true),
            colour_theme: (0, 0),
            plugins: 0,
            palette: Theme::Darker,
            high_contrast: false,
            saturation: 1f32.to_bits(),
        };
        let others = [
            Look { css: (2, true), ..look },
            Look { css: (1, false), ..look },
            Look { colour_theme: (1, 0), ..look },
            Look { colour_theme: (0, 1), ..look },
            Look { plugins: 1, ..look },
            Look { palette: Theme::Light, ..look },
            Look { high_contrast: true, ..look },
            Look { saturation: 0.5f32.to_bits(), ..look },
        ];
        let ask = |look: Look, name: &str, value: u32, acted: bool| {
            get(look, name, |name| Theme::Darker.known_name(name), || (rgba(value), acted))
        };
        let name = "--text-default";
        for (value, other) in (10..).zip(others) {
            let acted = value % 2 == 0;
            assert_eq!(ask(look, name, value, acted), (rgba(value), false));
            assert_eq!(ask(look, name, 1, !acted), (rgba(value), acted), "kept");
            assert_eq!(ask(look, "--no-such-token", 2, true), (rgba(2), false));
            assert_eq!(ask(look, "--no-such-token", 3, true), (rgba(3), false), "not kept");
            assert_eq!(ask(look, name, 1, !acted), (rgba(value), acted), "still kept");
            assert_eq!(ask(other, name, 4, true), (rgba(4), false), "{other:?}");
        }
    }
}
