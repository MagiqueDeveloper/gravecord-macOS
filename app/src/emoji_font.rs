//! Emoji in plain text, such as a channel's name: the official client draws the name as text (modules 47167 and
//! 166444, a channel mention's text in module 605275), and Chromium gives an emoji-presentation sequence (a character
//! Unicode shows as emoji, a base character followed by U+FE0F, a keycap) the system's colour emoji font even where the
//! text font has a plain glyph for its first character. DirectWrite's fallback picks a font by character and never
//! looks at the selector, so `⬆️` came out as the plain arrow of a symbol font. The runs made here give those
//! sequences the colour emoji family.

use crate::ui::emoji_names::{drawn, has_pictures};
use gpui::{AnyElement, HighlightStyle, IntoElement, SharedString, StyledText, TextRun};
use std::ops::Range;

/// The system's colour emoji family.
#[cfg(windows)]
const FAMILY: Option<&str> = Some("Segoe UI Emoji");
#[cfg(not(windows))]
const FAMILY: Option<&str> = None;

/// The byte ranges of `text` drawn with the colour emoji font: the emoji of Discord's table (`emoji_prefix`, which
/// leaves a base character without U+FE0F to the text font) and any character followed by U+FE0F, a keycap's U+20E3
/// included.
pub(crate) fn ranges(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    if text.is_ascii() {
        return found;
    }
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let length = dc_tokens::emoji_prefix(rest).or_else(|| {
            let first = rest.chars().next()?.len_utf8();
            let selected = rest[first..].strip_prefix('\u{fe0f}')?;
            let keycap = if selected.starts_with('\u{20e3}') {
                '\u{20e3}'.len_utf8()
            } else {
                0
            };
            Some(first + '\u{fe0f}'.len_utf8() + keycap)
        });
        match length {
            Some(length) => {
                found.push(at..at + length);
                at += length;
            }
            None => at += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    found
}

/// `run`, which covers all of `text`, cut so each of its emoji is a run of its own in the colour emoji family.
pub(crate) fn split_run(text: &str, run: TextRun) -> Vec<TextRun> {
    split_runs(text, vec![run])
}

/// `runs`, which cover all of `text` in order, cut at the edges of each emoji so the emoji's part of every run is in
/// the colour emoji family.
pub(crate) fn split_runs(text: &str, runs: Vec<TextRun>) -> Vec<TextRun> {
    let Some(family) = FAMILY else {
        return runs;
    };
    let emoji = ranges(text);
    if emoji.is_empty() {
        return runs;
    }
    let mut split = Vec::with_capacity(runs.len() + emoji.len() * 2);
    let mut start = 0;
    for run in runs {
        let end = start + run.len;
        let mut at = start;
        for range in emoji
            .iter()
            .filter(|range| range.start < end && range.end > start)
        {
            let (from, to) = (range.start.max(start), range.end.min(end));
            if at < from {
                split.push(TextRun {
                    len: from - at,
                    ..run.clone()
                });
            }
            let mut emoji_run = TextRun {
                len: to - from,
                ..run.clone()
            };
            emoji_run.font.family = SharedString::new_static(family);
            split.push(emoji_run);
            at = to;
        }
        if at < end {
            split.push(TextRun {
                len: end - at,
                ..run
            });
        }
        start = end;
    }
    split
}

/// `text` as a text element in the inherited style, its emoji in the colour emoji family, or as the pictures of a set
/// that names show (`emoji_names`).
pub(crate) fn text(text: impl Into<SharedString>) -> AnyElement {
    let text = text.into();
    drawn(&text.clone(), styled(text, Vec::new()))
}

/// Plain text that may hold a name: the inherited font alone, unless names show pictures.
pub(crate) fn name(name: impl Into<SharedString>) -> AnyElement {
    let name = name.into();
    if has_pictures(&name) {
        text(name)
    } else {
        name.into_any_element()
    }
}

/// [`name`] with parts in a style of their own, in order.
pub(crate) fn name_with(
    name: impl Into<SharedString>,
    parts: Vec<(Range<usize>, HighlightStyle)>,
) -> AnyElement {
    let name = name.into();
    if has_pictures(&name) {
        drawn(&name.clone(), styled(name, parts))
    } else {
        StyledText::new(name).with_highlights(parts).into_any_element()
    }
}

/// `parts` with each emoji a part of its own, which keeps the style of the part it is in.
fn cut_parts(
    emoji: &[Range<usize>],
    parts: Vec<(Range<usize>, HighlightStyle)>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut cut: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut emoji = emoji.iter().peekable();
    for (part, style) in parts {
        while let Some(one) = emoji.next_if(|one| one.end <= part.start) {
            cut.push((one.clone(), HighlightStyle::default()));
        }
        let mut at = part.start;
        while let Some(one) = emoji.next_if(|one| one.end <= part.end) {
            if at < one.start {
                cut.push((at..one.start, style));
            }
            cut.push((one.start.max(at)..one.end, style));
            at = one.end;
        }
        if at < part.end {
            cut.push((at..part.end, style));
        }
    }
    cut.extend(emoji.map(|one| (one.clone(), HighlightStyle::default())));
    cut
}

fn styled(text: SharedString, parts: Vec<(Range<usize>, HighlightStyle)>) -> StyledText {
    let emoji = if FAMILY.is_some() {
        ranges(&text)
    } else {
        Vec::new()
    };
    let Some(family) = FAMILY.filter(|_| !emoji.is_empty()) else {
        return if parts.is_empty() {
            StyledText::new(text)
        } else {
            StyledText::new(text).with_highlights(parts)
        };
    };
    StyledText::new(text)
        .with_highlights(cut_parts(&emoji, parts))
        .with_font_family_overrides(
            emoji
                .into_iter()
                .map(|range| (range, SharedString::new_static(family))),
        )
}

#[cfg(test)]
mod tests {
    use super::{FAMILY, cut_parts, ranges, split_run, split_runs};
    use gpui::{FontWeight, HighlightStyle, TextRun, font, hsla};

    /// Two bold names in a sentence, one with an emoji in it: the emoji stays bold, one outside stays plain.
    #[test]
    fn the_parts_of_a_text_are_cut_around_its_emoji() {
        let bold = HighlightStyle {
            font_weight: Some(FontWeight(600.)),
            ..HighlightStyle::default()
        };
        let text = "\u{1f4dd} a\u{1f4dd}b and c \u{1f4dd}";
        let parts = vec![(5..11, bold), (16..17, bold)];
        let plain = HighlightStyle::default();
        assert_eq!(
            cut_parts(&ranges(text), parts),
            [
                (0..4, plain),
                (5..6, bold),
                (6..10, bold),
                (10..11, bold),
                (16..17, bold),
                (18..22, plain)
            ]
        );
    }

    #[test]
    fn a_base_character_takes_the_emoji_font_only_with_its_selector() {
        // The report's channel: U+2B06 U+FE0F, then the text.
        assert_eq!(ranges("\u{2b06}\u{fe0f}|ranking"), vec![0..6]);
        // Without the selector, or with the text one, the arrow is text.
        assert!(ranges("\u{2b06}|bare-arrow").is_empty());
        assert!(ranges("\u{2b06}\u{fe0e}|text").is_empty());
        // An emoji shown as emoji by default, and a keycap.
        assert_eq!(ranges("\u{1f4dd}|trivia"), vec![0..4]);
        assert_eq!(ranges("1\u{fe0f}\u{20e3}-keycap"), vec![0..7]);
        assert_eq!(ranges("a \u{2764}\u{fe0f} b"), vec![2..8]);
        assert!(ranges("general").is_empty());
        assert!(ranges("caf\u{e9}").is_empty());
    }

    #[test]
    fn a_run_is_cut_around_each_emoji() {
        let run = TextRun {
            len: 12,
            font: font("gg sans"),
            color: hsla(0., 0., 1., 1.),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let text = "x\u{2b06}\u{fe0f}|rank";
        let runs = split_run(text, run.clone());
        let Some(family) = FAMILY else {
            assert_eq!(runs, vec![run]);
            return;
        };
        let shape: Vec<(usize, &str)> = runs
            .iter()
            .map(|run| (run.len, run.font.family.as_ref()))
            .collect();
        assert_eq!(shape, vec![(1, "gg sans"), (6, family), (5, "gg sans")]);
        assert!(runs.iter().all(|one| one.color == run.color));
        assert_eq!(split_run("general", run.clone()), vec![run]);
    }

    #[test]
    fn runs_of_one_character_each_keep_their_colours() {
        // A role gradient colours each character with a run of its own; the emoji's two runs both take the font.
        let text = "a\u{2b06}\u{fe0f}b";
        let runs: Vec<TextRun> = text
            .chars()
            .enumerate()
            .map(|(index, character)| TextRun {
                len: character.len_utf8(),
                font: font("gg sans"),
                color: hsla(index as f32 / 4., 1., 0.5, 1.),
                background_color: None,
                underline: None,
                strikethrough: None,
            })
            .collect();
        let split = split_runs(text, runs.clone());
        let Some(family) = FAMILY else {
            assert_eq!(split, runs);
            return;
        };
        let shape: Vec<(usize, &str)> = split
            .iter()
            .map(|run| (run.len, run.font.family.as_ref()))
            .collect();
        assert_eq!(
            shape,
            vec![(1, "gg sans"), (3, family), (3, family), (1, "gg sans")]
        );
        assert!(
            split
                .iter()
                .zip(&runs)
                .all(|(one, other)| one.color == other.color)
        );
    }
}
