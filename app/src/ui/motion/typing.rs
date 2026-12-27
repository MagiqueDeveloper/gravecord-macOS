//! Not in the pinned client: the typing indicator's row fades in and out, as in Discord's native client ("Phoenix"). The pinned build mounts and unmounts it at once (`.typing_U9Tvvz` has no transition).
//!
//! Phoenix's `chat/typing.rs` wraps the row (`typing-row`) in a presence with the slot `chat-typing-fade`: the same
//! transition for entering and leaving, 500 ms with curve 4 (`ease-in-out`, spec at RVA `0x154da7d8`), drives the
//! row's opacity, and the row stays mounted while it fades out. Under reduced motion it shows and goes at once.
//!
//! The emoji of a custom typing indicator move as `_N7h8JL` of build 700817's stylesheet has them ([`emoji_move`]).

use super::{Css, Ease, keep_animating_here_from, key, now, over_regions, reduced, value_from};
use dc_state::Id;
use dc_state::typing_style::{TypingAnimation, TypingStyle};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// `chat-typing-fade`: 500 ms, `ease-in-out`, in both directions.
pub const FADE: Css = Css::new(500., Ease::EaseInOut).full_motion();

thread_local! {
    /// The people the row last named, per channel, so a fading row keeps its text.
    static LAST: RefCell<HashMap<Id, Vec<Id>>> = RefCell::new(HashMap::new());
    /// The custom indicator the row last drew, per channel, kept as long.
    static LAST_STYLE: RefCell<HashMap<Id, Arc<TypingStyle>>> = RefCell::new(HashMap::new());
    /// Since when the emoji of each place that shows an indicator move, and which emoji they are.
    static MOVING: RefCell<HashMap<u64, (u64, f64)>> = RefCell::new(HashMap::new());
}

/// The custom indicator the row of `channel` draws this frame: `style` while someone types, the last one while the
/// row fades out. Asked before [`row`], which forgets it with the names.
pub fn row_style(
    channel: Id,
    typing: bool,
    style: Option<Arc<TypingStyle>>,
) -> Option<Arc<TypingStyle>> {
    LAST_STYLE.with(|last| {
        let mut last = last.borrow_mut();
        if typing {
            match &style {
                Some(style) => last.insert(channel, style.clone()),
                None => last.remove(&channel),
            };
            return style;
        }
        last.get(&channel).cloned()
    })
}

/// The place of the chat row's emoji, for [`emoji_move`].
pub fn row_place(channel: Id) -> u64 {
    key(&("typing-emoji", channel))
}

/// How far an emoji of the indicator is from its place, in parts of its size, and its scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmojiMove {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
}

impl EmojiMove {
    pub const STILL: Self = Self {
        x: 0.,
        y: 0.,
        scale: 1.,
    };
}

/// How often the moving emoji take their next position, all three at once: as often as the CSS typing dots do.
const EMOJI_STEP: f64 = 25.;
/// `animation-delay` between one emoji and the next.
const EMOJI_STAGGER: f64 = 320.;

/// Emoji `index` of the indicator shown at `place`, whose emoji hash to `emojis`: other emoji there start over, as
/// newly mounted ones do. Pulse and wave run 1.28 s, `ease-in-out` between keyframes at 0, 25 and 50 percent, and rest
/// for the second half; the ring runs 1.6 s, linear, round a circle of 6.25% of the emoji, which stays upright. The
/// names of the animations are set under `.full-motion` only: reduced motion is still.
pub fn emoji_move(place: u64, emojis: u64, animation: TypingAnimation, index: usize) -> EmojiMove {
    if reduced() || animation == TypingAnimation::None {
        return EmojiMove::STILL;
    }
    let now = now();
    let since = MOVING.with(|moving| {
        let mut moving = moving.borrow_mut();
        let entry = moving.entry(place).or_insert((emojis, now));
        if entry.0 != emojis {
            *entry = (emojis, now);
        }
        entry.1
    });
    // The steps are counted from the first emoji's start, so the three never ask for frames of their own.
    let step = ((now - since) / EMOJI_STEP).floor() * EMOJI_STEP;
    let still_until = |time: f64| {
        keep_animating_here_from(since + (time / EMOJI_STEP).ceil() * EMOJI_STEP);
        EmojiMove::STILL
    };
    let start = EMOJI_STAGGER * index as f64;
    if step < start {
        return still_until(start);
    }
    let ring = animation == TypingAnimation::Ring;
    let period = if ring { 1600. } else { 1280. };
    let at = (step - start) % period;
    if !ring && at >= period / 2. {
        return still_until(step - at + period);
    }
    keep_animating_here_from(since + step + EMOJI_STEP);
    let phase = at / period;
    if ring {
        let (sin, cos) = (phase * std::f64::consts::TAU).sin_cos();
        return EmojiMove {
            x: (-0.0625 * sin) as f32,
            y: (0.0625 * (cos - 1.)) as f32,
            scale: 1.,
        };
    }
    let rise = if phase < 0.25 {
        Ease::EaseInOut.apply(phase / 0.25)
    } else {
        1. - Ease::EaseInOut.apply((phase - 0.25) / 0.25)
    } as f32;
    if animation == TypingAnimation::Wave {
        EmojiMove {
            y: -0.12 * rise,
            ..EmojiMove::STILL
        }
    } else {
        EmojiMove {
            scale: 1. + 0.16 * rise,
            ..EmojiMove::STILL
        }
    }
}

/// The row of `channel` this frame: the people to name and its opacity, or `None` when it is not drawn. `typing` is
/// who types now; once nobody does the row fades out with the names it had.
pub fn row(channel: Id, typing: Vec<Id>) -> Option<(Vec<Id>, f32)> {
    let shown = !typing.is_empty();
    // The row lies in the form, which the main view draws: no region reads its fade.
    let opacity = over_regions(|| {
        value_from(
            key(&("chat-typing-fade", channel)),
            0.,
            if shown { 1. } else { 0. },
            FADE,
        )
    });
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if shown {
            last.insert(channel, typing.clone());
            return Some((typing, opacity));
        }
        if opacity <= 0. {
            last.remove(&channel);
            LAST_STYLE.with(|last| last.borrow_mut().remove(&channel));
            MOVING.with(|moving| moving.borrow_mut().remove(&row_place(channel)));
            return None;
        }
        last.get(&channel).cloned().map(|names| (names, opacity))
    })
}

#[cfg(test)]
pub(crate) fn reset_for_tests() {
    LAST.with(|last| last.borrow_mut().clear());
    LAST_STYLE.with(|last| last.borrow_mut().clear());
    MOVING.with(|moving| moving.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::motion::{begin_frame, freeze, reset_for_tests as reset_motion};

    fn at(ms: f64, reduced: bool) {
        freeze(Some(ms));
        begin_frame(reduced);
    }

    #[test]
    fn the_row_fades_in_over_500ms_ease_in_out() {
        reset_motion();
        reset_for_tests();
        at(0., false);
        assert_eq!(row(1, Vec::new()), None);
        at(16., false);
        assert_eq!(row(1, vec![7]), Some((vec![7], 0.)));
        at(266., false);
        let (_, half) = row(1, vec![7]).expect("shown");
        assert!((half - 0.5).abs() < 0.01, "{half}");
        at(516., false);
        assert_eq!(row(1, vec![7]), Some((vec![7], 1.)));
    }

    #[test]
    fn the_row_keeps_its_names_while_it_fades_out() {
        reset_motion();
        reset_for_tests();
        at(0., false);
        let _ = row(2, vec![7, 8]);
        at(600., false);
        assert_eq!(row(2, vec![7, 8]), Some((vec![7, 8], 1.)));
        at(616., false);
        let (names, opacity) = row(2, Vec::new()).expect("fading");
        assert_eq!(names, vec![7, 8]);
        assert_eq!(opacity, 1.);
        at(866., false);
        let (_, opacity) = row(2, Vec::new()).expect("fading");
        assert!((opacity - 0.5).abs() < 0.01, "{opacity}");
        at(1116., false);
        assert_eq!(row(2, Vec::new()), None);
    }

    #[test]
    fn reduced_motion_shows_and_hides_at_once() {
        reset_motion();
        reset_for_tests();
        at(0., true);
        assert_eq!(row(3, vec![7]), Some((vec![7], 1.)));
        at(16., true);
        assert_eq!(row(3, Vec::new()), None);
    }

    #[test]
    fn the_row_keeps_its_custom_indicator_while_it_fades_out() {
        reset_motion();
        reset_for_tests();
        let style = Arc::new(TypingStyle {
            text: 7,
            ..TypingStyle::default()
        });
        at(0., false);
        assert_eq!(row_style(4, true, Some(style.clone())), Some(style.clone()));
        let _ = row(4, vec![7]);
        at(600., false);
        let _ = row(4, vec![7]);
        // Nobody types: the store has no style any more, the row still shows the last one.
        at(616., false);
        assert_eq!(row_style(4, false, None), Some(style.clone()));
        assert!(row(4, Vec::new()).is_some());
        at(1200., false);
        assert_eq!(row(4, Vec::new()), None);
        assert_eq!(row_style(4, false, None), None);
        // A notice without a style takes the last one away.
        let _ = row_style(4, true, Some(style));
        assert_eq!(row_style(4, true, None), None);
        assert_eq!(row_style(4, false, None), None);
    }

    #[test]
    fn the_emoji_move_one_after_the_other_and_rest_for_half_the_time() {
        reset_motion();
        reset_for_tests();
        let pulse = |index| emoji_move(1, 1, TypingAnimation::Pulse, index);
        at(1000., false);
        assert_eq!([pulse(0), pulse(1)], [EmojiMove::STILL; 2]);
        // The top of the first one's pulse, when the second one starts.
        at(1325., false);
        assert!((pulse(0).scale - 1.16).abs() < 0.004, "{:?}", pulse(0));
        assert!(pulse(1).scale < 1.001);
        at(1650., false);
        assert_eq!(pulse(0), EmojiMove::STILL);
        assert!(pulse(1).scale > 1.15);
        at(2200., false);
        assert_eq!(pulse(0), EmojiMove::STILL);
        // Other emoji in the same place start over.
        at(2600., false);
        assert!(pulse(0).scale > 1.15);
        assert_eq!(
            emoji_move(1, 2, TypingAnimation::Pulse, 0),
            EmojiMove::STILL
        );
    }

    #[test]
    fn the_three_emoji_take_their_steps_together() {
        for (animation, period) in [(TypingAnimation::Ring, 1600), (TypingAnimation::Wave, 1280)] {
            reset_motion();
            reset_for_tests();
            let mut looks = Vec::new();
            for ms in 0..=1000 + period {
                at(f64::from(ms), false);
                let look = [0, 1, 2].map(|index| emoji_move(1, 1, animation, index));
                if ms >= 1000 && looks.last() != Some(&look) {
                    looks.push(look);
                }
            }
            // One every 25 ms, and the one at the start.
            let most = period as usize / 25 + 2;
            assert!(looks.len() <= most, "{animation:?}: {} looks", looks.len());
        }
    }

    #[test]
    fn the_wave_lifts_an_emoji_and_the_ring_leads_it_round() {
        reset_motion();
        reset_for_tests();
        at(0., false);
        let _ = emoji_move(1, 1, TypingAnimation::Wave, 0);
        let _ = emoji_move(2, 1, TypingAnimation::Ring, 0);
        at(325., false);
        let wave = emoji_move(1, 1, TypingAnimation::Wave, 0);
        assert!((wave.y + 0.12).abs() < 0.003 && wave.x == 0., "{wave:?}");
        at(400., false);
        let quarter = emoji_move(2, 1, TypingAnimation::Ring, 0);
        assert!((quarter.x + 0.0625).abs() < 1e-4, "{quarter:?}");
        assert!((quarter.y + 0.0625).abs() < 1e-4, "{quarter:?}");
        at(800., false);
        let half = emoji_move(2, 1, TypingAnimation::Ring, 0);
        assert!(half.x.abs() < 1e-4, "{half:?}");
        assert!((half.y + 0.125).abs() < 1e-4, "{half:?}");
    }

    #[test]
    fn reduced_motion_and_no_animation_leave_the_emoji_still() {
        reset_motion();
        reset_for_tests();
        for (reduced, animation) in [(true, TypingAnimation::Wave), (false, TypingAnimation::None)] {
            at(0., reduced);
            let _ = emoji_move(1, 1, animation, 0);
            at(320., reduced);
            assert_eq!(emoji_move(1, 1, animation, 0), EmojiMove::STILL);
        }
    }
}
