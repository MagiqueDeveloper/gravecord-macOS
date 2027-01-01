//! Design tokens of the pinned build, resolved per theme by `tools/dump-tokens.mjs`.

mod emoji;
mod generated;
mod graph;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
    Darker,
    Midnight,
}

impl Theme {
    fn table(self) -> &'static [(&'static str, u32)] {
        match self {
            Self::Dark => generated::DARK,
            Self::Light => generated::LIGHT,
            Self::Darker => generated::DARKER,
            Self::Midnight => generated::MIDNIGHT,
        }
    }

    /// All `(name, 0xRRGGBBAA)` tokens of this palette.
    pub fn all(self) -> &'static [(&'static str, u32)] {
        self.table()
    }

    /// Whether the palette has a token of this name (`color` falls back to transparent for one it has not).
    pub fn has(self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// `0xRRGGBBAA` of a token, if the palette has it.
    pub fn get(self, name: &str) -> Option<u32> {
        let table = self.table();
        let index = table.binary_search_by(|(key, _)| (*key).cmp(name)).ok()?;
        Some(table[index].1)
    }

    /// The palette's own copy of a token's name, if it has the token.
    pub fn known_name(self, name: &str) -> Option<&'static str> {
        let table = self.table();
        let index = table.binary_search_by(|(key, _)| (*key).cmp(name)).ok()?;
        Some(table[index].0)
    }

    /// The official declaration of a colour token that reads other variables (module 952007): `var(--blurple-36)` for
    /// `--icon-brand` on Darker. A theme that sets what it reads changes the token on official.
    pub fn derivation(self, name: &str) -> Option<&'static str> {
        let find = |table: &'static [(&'static str, &'static str)]| {
            let index = table.binary_search_by(|(key, _)| (*key).cmp(name)).ok()?;
            Some(table[index].1)
        };
        find(self.graph()).or_else(|| find(graph::SHARED))
    }

    /// Every `(token, declaration)` [`Self::derivation`] knows for this palette.
    pub fn derivations(self) -> impl Iterator<Item = (&'static str, &'static str)> {
        graph::SHARED.iter().chain(self.graph()).copied()
    }

    fn graph(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Dark => graph::DARK,
            Self::Light => graph::LIGHT,
            Self::Darker => graph::DARKER,
            Self::Midnight => graph::MIDNIGHT,
        }
    }

    /// `0xRRGGBBAA` of a token. Unknown names are a programming error: they come from code, not from data, so a
    /// debug build stops on one. A release build warns once per name and draws it transparent, as CSS draws a
    /// background or border whose `var()` does not resolve, instead of taking the client down.
    pub fn color(self, name: &str) -> u32 {
        self.get(name).unwrap_or_else(|| {
            debug_assert!(false, "unknown design token {name}");
            unknown(name)
        })
    }
}

/// What an unknown token resolves to outside debug builds.
pub const UNKNOWN_TOKEN: u32 = 0x0000_0000;

/// The colour of an unknown token, warned about the first time the name is asked for.
fn unknown(name: &str) -> u32 {
    if first_unknown(name) {
        tracing::warn!(token = name, "unknown design token, drawn transparent");
    }
    UNKNOWN_TOKEN
}

fn first_unknown(name: &str) -> bool {
    use std::collections::HashSet;
    use std::sync::{Mutex, OnceLock};
    static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    WARNED
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(name.to_owned())
}

pub mod emoji_data;

/// A unicode emoji by any of its names (`nameToEmoji`).
pub fn emoji_by_name(name: &str) -> Option<&'static emoji_data::Emoji> {
    let index = emoji_data::NAMES
        .binary_search_by(|(known, _)| (*known).cmp(name))
        .ok()?;
    emoji_data::EMOJIS.get(usize::from(emoji_data::NAMES[index].1))
}

/// Drawn as text, never as a picture (`V` of module 673375).
const TEXT_ONLY_EMOJI: [&str; 6] = [
    "\u{2122}",
    "\u{2122}\u{fe0f}",
    "\u{a9}",
    "\u{a9}\u{fe0f}",
    "\u{ae}",
    "\u{ae}\u{fe0f}",
];

/// The longest key of `emoji::EMOJI_FILES`.
const LONGEST_KEY: usize = {
    let mut longest = 0;
    let mut index = 0;
    while index < emoji::EMOJI_FILES.len() {
        if emoji::EMOJI_FILES[index].0.len() > longest {
            longest = emoji::EMOJI_FILES[index].0.len();
        }
        index += 1;
    }
    longest
};

/// The asset file name of a unicode emoji (`getURL` of module 673375): without a zero width joiner the first
/// variation selector is dropped, a joined sequence is looked up as it is, and the code points are joined as lower
/// case hex with `-`. ™, © and ® have none, and neither has a text whose name is longer than any emoji's.
fn emoji_asset_key<'a>(text: &str, name: &'a mut [u8; LONGEST_KEY]) -> Option<&'a str> {
    if TEXT_ONLY_EMOJI.contains(&text) {
        return None;
    }
    let mut keep_selector = text.contains('\u{200d}');
    let mut length = 0;
    for character in text.chars() {
        if character == '\u{fe0f}' && !keep_selector {
            keep_selector = true;
            continue;
        }
        if length > 0 {
            *name.get_mut(length)? = b'-';
            length += 1;
        }
        let code = u32::from(character);
        let digits = (code | 1).ilog2() / 4 + 1;
        for digit in (0..digits).rev() {
            *name.get_mut(length)? = b"0123456789abcdef"[(code >> (4 * digit) & 15) as usize];
            length += 1;
        }
    }
    std::str::from_utf8(&name[..length]).ok()
}

/// The asset file of a unicode emoji, by `emoji_asset_key`.
pub fn emoji_file(text: &str) -> Option<&'static str> {
    Some(emoji::EMOJI_FILES[emoji_place(text)?].1)
}

/// The place of a unicode emoji in `emoji::EMOJI_FILES`.
fn emoji_place(text: &str) -> Option<usize> {
    let mut name = [0; LONGEST_KEY];
    let key = emoji_asset_key(text, &mut name)?;
    emoji::EMOJI_FILES
        .binary_search_by(|(known, _)| (*known).cmp(key))
        .ok()
}

/// Finds emoji by the file of their picture, or by a text that may lack the variation selectors of their full form.
/// 16 KB, so it is made only while something asks.
pub struct EmojiIndex {
    /// Places in `emoji::EMOJI_FILES`, sorted by file name.
    by_file: Box<[u16]>,
    /// For each place in `emoji::EMOJI_FILES` the emoji of `emoji_data::EMOJIS`, `NO_EMOJI` for a picture without one.
    emoji: Box<[u16]>,
}

const NO_EMOJI: u16 = u16::MAX;

impl Default for EmojiIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl EmojiIndex {
    /// The heap it holds.
    pub const BYTES: usize = emoji::EMOJI_FILES.len() * 2 * size_of::<u16>();

    pub fn new() -> Self {
        let mut emoji = vec![NO_EMOJI; emoji::EMOJI_FILES.len()].into_boxed_slice();
        for (index, known) in emoji_data::EMOJIS.iter().enumerate() {
            if let Some(place) = emoji_place(known.surrogates) {
                emoji[place] = index as u16;
            }
        }
        let mut by_file: Box<[u16]> = (0..emoji::EMOJI_FILES.len() as u16).collect();
        by_file.sort_unstable_by_key(|&place| (emoji::EMOJI_FILES[usize::from(place)].1, place));
        Self { by_file, emoji }
    }

    /// The first emoji (an index of `emoji_data::EMOJIS`) drawn with `file`. A few share one: eight of the families
    /// have the same silhouette.
    pub fn of_file(&self, file: &str) -> Option<u16> {
        let name = |place: &u16| emoji::EMOJI_FILES[usize::from(*place)].1;
        let first = self.by_file.partition_point(|place| name(place) < file);
        self.by_file[first..]
            .iter()
            .take_while(|place| name(place) == file)
            .map(|place| self.emoji[usize::from(*place)])
            .find(|&emoji| emoji != NO_EMOJI)
    }

    /// The emoji (an index of `emoji_data::EMOJIS`) `text` is drawn as.
    pub fn of_text(&self, text: &str) -> Option<u16> {
        Some(self.emoji[emoji_place(text)?]).filter(|&emoji| emoji != NO_EMOJI)
    }
}

/// Whether `character` can begin an emoji of the table: the leading code points of `emoji::EMOJI_FILES` (checked
/// by a test) fall in these ranges.
fn may_begin_emoji(character: char) -> bool {
    matches!(
        u32::from(character),
        0xA9 | 0xAE | 0x203C..=0x3299 | 0xE50A | 0x1F000..=0x1FAFF
    )
}

/// Code points that trigger emoji presentation in `E` of module 7584 (non-BMP surrogates, ZWJ, VS16,
/// combining marks and the 61 default-emoji BMP characters; `\uFE0E` selects text presentation instead).
fn triggers_emoji_presentation(character: char) -> bool {
    matches!(
        u32::from(character),
        0x10000..=0x10FFFF
            | 0x200D
            | 0xFE0F
            | 0x0300..=0x036F
            | 0x20D0..=0x20FF
            | 0xFE20..=0xFE2F
            | 0x231A..=0x231B
            | 0x23E9..=0x23EC
            | 0x23F0
            | 0x23F3
            | 0x25FD..=0x25FE
            | 0x2614..=0x2615
            | 0x2648..=0x2653
            | 0x267F
            | 0x2693
            | 0x26A1
            | 0x26A7
            | 0x26AA..=0x26AB
            | 0x26BD..=0x26BE
            | 0x26C4..=0x26C5
            | 0x26CE
            | 0x26D4
            | 0x26EA
            | 0x26F2..=0x26F3
            | 0x26F5
            | 0x26FA
            | 0x26FD
            | 0x2705
            | 0x270A..=0x270B
            | 0x2728
            | 0x274C
            | 0x274E
            | 0x2753..=0x2755
            | 0x2757
            | 0x2795..=0x2797
            | 0x27B0
            | 0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
    )
}

/// The longest emoji at the start of `text`, with its length in bytes, a trailing variation selector included.
/// Follows module 7584 (`E` / `A` / `findInlineEmojisFromSurrogates`): a trailing `\uFE0E` selects text
/// presentation, and a BMP character outside `E` only parses as an emoji with `\uFE0F` or a joiner/modifier.
pub fn emoji_prefix(text: &str) -> Option<usize> {
    let first = text.chars().next()?;
    // Every emoji of the table but the keycaps (`1\u{20e3}`), which stay text here, begins in one of these: anything
    // else (ASCII, accented letters, CJK, Hangul) is text, without the lookups below.
    if first.is_ascii() || !may_begin_emoji(first) {
        return None;
    }
    let mut best = None;
    for (index, character) in text.char_indices().take(12) {
        let end = index + character.len_utf8();
        if emoji_file(&text[..end]).is_some() {
            best = Some(end);
        }
    }
    best.filter(|&end| {
        !text[end..].starts_with('\u{fe0e}')
            && text[..end].chars().any(triggers_emoji_presentation)
    })
}

#[cfg(test)]
mod tests {
    use super::{
        LONGEST_KEY, Theme, UNKNOWN_TOKEN, emoji_asset_key, emoji_file, emoji_prefix, first_unknown, unknown,
    };

    /// The release path of `color` for a name no palette has: transparent, and warned about only the first time.
    #[test]
    fn an_unknown_token_falls_back_to_transparent_and_warns_once() {
        assert_eq!(Theme::Dark.get("--bg-brand"), None);
        assert_eq!(unknown("--bg-brand"), UNKNOWN_TOKEN);
        assert_eq!(unknown("--bg-brand"), UNKNOWN_TOKEN);
        assert!(!first_unknown("--bg-brand"));
        assert!(first_unknown("--border-faint-test-only"));
        assert!(!first_unknown("--border-faint-test-only"));
    }

    #[test]
    fn get_and_color_agree_on_a_known_token() {
        let value = Theme::Light.get("--text-default").unwrap();
        assert_eq!(Theme::Light.color("--text-default"), value);
    }

    #[test]
    fn emoji_names_resolve() {
        assert!(
            super::emoji_data::NAMES
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0)
        );
        assert_eq!(
            super::emoji_by_name("joy").map(|emoji| emoji.surrogates),
            Some("\u{1f602}")
        );
        assert_eq!(
            super::emoji_by_name("+1").map(|emoji| emoji.names[0]),
            Some("thumbsup")
        );
        assert!(super::emoji_by_name("not_an_emoji").is_none());
    }

    #[test]
    fn every_emoji_begins_where_the_quick_check_looks() {
        for (key, _) in super::emoji::EMOJI_FILES {
            let first = u32::from_str_radix(key.split('-').next().unwrap(), 16).unwrap();
            let first = char::from_u32(first).unwrap();
            assert!(first.is_ascii() || super::may_begin_emoji(first), "{key}");
        }
        assert_eq!(emoji_prefix("\u{4e2d}\u{6587}"), None);
        assert_eq!(emoji_prefix("\u{e9}t\u{e9}"), None);
    }

    #[test]
    fn emoji_prefix_takes_the_longest_sequence() {
        assert_eq!(emoji_prefix("\u{1f600} hi"), Some(4));
        assert_eq!(emoji_prefix("\u{2764}\u{fe0f}x"), Some(6));
        assert_eq!(emoji_prefix("plain"), None);
        assert_eq!(emoji_prefix("\u{e7}\u{131}\u{11f}"), None);
    }

    #[test]
    fn emoji_map_to_the_captured_assets() {
        assert_eq!(emoji_file("\u{1f44d}"), Some("a4faf6864a96a042.svg"));
        assert_eq!(emoji_file("\u{1f525}"), Some("a7bd71d6389d0dfe.svg"));
        assert_eq!(emoji_file("not an emoji"), None);
    }

    #[test]
    fn emoji_are_found_by_their_file_and_by_a_text_without_its_selector() {
        let index = super::EmojiIndex::new();
        let name = |emoji: Option<u16>| emoji.map(|emoji| super::emoji_data::EMOJIS[usize::from(emoji)].names[0]);
        assert_eq!(name(index.of_file("a7bd71d6389d0dfe.svg")), Some("fire"));
        assert_eq!(name(index.of_file("0000000000000000.svg")), None);
        assert_eq!(name(index.of_file("")), None);
        assert_eq!(name(index.of_text("\u{2764}")), Some("heart"));
        assert_eq!(name(index.of_text("\u{2764}\u{fe0f}")), Some("heart"));
        assert_eq!(name(index.of_text("text")), None);
        for (at, emoji) in super::emoji_data::EMOJIS.iter().enumerate() {
            let Some(file) = emoji_file(emoji.surrogates) else {
                continue;
            };
            assert_eq!(index.of_text(emoji.surrogates), Some(at as u16), "{}", emoji.names[0]);
            // The first of those that share the picture.
            let found = index.of_file(file).unwrap();
            assert_eq!(emoji_file(super::emoji_data::EMOJIS[usize::from(found)].surrogates), Some(file));
        }
    }

    #[test]
    fn a_lone_emoji_drops_its_first_variation_selector() {
        assert_eq!(emoji_file("\u{2764}\u{fe0f}"), emoji_file("\u{2764}"));
        let mut name = [0; LONGEST_KEY];
        assert_eq!(emoji_asset_key("\u{2764}\u{fe0f}", &mut name), Some("2764"));
        assert_eq!(
            emoji_asset_key("\u{2764}\u{fe0f}\u{fe0f}", &mut name),
            Some("2764-fe0f")
        );
    }

    /// `emoji_file` and `emoji_prefix` as they were written first: a string per code point, and every lookup made for
    /// a digit too.
    mod before {
        use crate::{TEXT_ONLY_EMOJI, emoji, may_begin_emoji, triggers_emoji_presentation};

        pub fn emoji_asset_key(text: &str) -> Option<String> {
            if TEXT_ONLY_EMOJI.contains(&text) {
                return None;
            }
            let text = if text.contains('\u{200d}') {
                std::borrow::Cow::Borrowed(text)
            } else {
                std::borrow::Cow::Owned(text.replacen('\u{fe0f}', "", 1))
            };
            let codepoints: Vec<String> = text
                .chars()
                .map(|character| format!("{:x}", u32::from(character)))
                .collect();
            Some(codepoints.join("-"))
        }

        pub fn emoji_file(text: &str) -> Option<&'static str> {
            let key = emoji_asset_key(text)?;
            let index = emoji::EMOJI_FILES
                .binary_search_by(|(known, _)| (*known).cmp(key.as_str()))
                .ok()?;
            Some(emoji::EMOJI_FILES[index].1)
        }

        pub fn emoji_prefix(text: &str) -> Option<usize> {
            let first = text.chars().next()?;
            if first.is_ascii() && !matches!(first, '#' | '*' | '0'..='9') {
                return None;
            }
            if !first.is_ascii() && !may_begin_emoji(first) {
                return None;
            }
            let mut best = None;
            for (index, character) in text.char_indices().take(12) {
                let end = index + character.len_utf8();
                if emoji_file(&text[..end]).is_some() {
                    best = Some(end);
                }
            }
            best.filter(|&end| {
                !first.is_ascii()
                    && !text[end..].starts_with('\u{fe0e}')
                    && text[..end].chars().any(triggers_emoji_presentation)
            })
        }
    }

    /// Every emoji and random texts of emoji pieces, selectors, joiners, digits and other characters.
    #[test]
    fn emoji_lookups_answer_as_before() {
        let mut seed: u64 = std::env::var("EMOJI_SEED").ok().and_then(|seed| seed.parse().ok()).unwrap_or(5);
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let judge = |text: &str| {
            assert_eq!(emoji_file(text), before::emoji_file(text), "{text:?}");
            assert_eq!(emoji_prefix(text), before::emoji_prefix(text), "{text:?}");
        };
        let emojis = super::emoji_data::EMOJIS;
        let others = [
            "\u{fe0f}", "\u{fe0e}", "\u{200d}", "\u{20e3}", "\u{1f3fb}", "\u{1f3ff}", "#", "*", "7", "a", " ", "\0",
            "\u{e9}", "\u{a9}", "\u{ae}", "\u{2122}", "\u{1f1f9}", "\u{10ffff}", "\u{7f}", "\u{fff}", "\u{1000}",
        ];
        for emoji in emojis {
            judge(emoji.surrogates);
            judge(&format!("{}\u{fe0f}", emoji.surrogates));
            judge(&format!("{}\u{fe0e}", emoji.surrogates));
        }
        for _ in 0..20_000 {
            let mut text = String::new();
            for _ in 0..random(7) {
                if random(3) == 0 {
                    let mut pieces = emojis[random(emojis.len())].surrogates.chars();
                    let skipped = random(2);
                    text.extend(pieces.by_ref().skip(skipped));
                } else {
                    text.push_str(others[random(others.len())]);
                }
            }
            judge(&text);
        }
        judge(&"\u{1f600}".repeat(4000));
        judge(&"\u{1f600}\u{200d}".repeat(4000));
    }

    /// Every emoji of the data table, each skin tone variant included, has a picture except the text-only ones.
    #[test]
    fn every_emoji_of_the_table_has_an_asset() {
        let mut text_only = Vec::new();
        let mut missing = Vec::new();
        for emoji in super::emoji_data::EMOJIS {
            if super::TEXT_ONLY_EMOJI.contains(&emoji.surrogates) {
                text_only.push(emoji.names[0]);
                assert_eq!(emoji_file(emoji.surrogates), None, "{}", emoji.names[0]);
            } else if emoji_file(emoji.surrogates).is_none() {
                missing.push((emoji.names[0], before::emoji_asset_key(emoji.surrogates)));
            }
        }
        assert_eq!(missing, Vec::new());
        text_only.sort_unstable();
        assert_eq!(text_only, ["copyright", "registered", "tm"]);
    }

    #[test]
    fn joined_sequences_keep_their_variation_selectors() {
        let cases = [
            // face_in_clouds
            (
                "\u{1f636}\u{200d}\u{1f32b}\u{fe0f}",
                "1f636-200d-1f32b-fe0f",
                "e154bbc7b0f83454.svg",
            ),
            // heart_on_fire
            (
                "\u{2764}\u{fe0f}\u{200d}\u{1f525}",
                "2764-fe0f-200d-1f525",
                "20e498f90ddfc95f.svg",
            ),
            // rainbow_flag
            (
                "\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}",
                "1f3f3-fe0f-200d-1f308",
                "43c4377ffbafe2da.svg",
            ),
            // transgender_flag
            (
                "\u{1f3f3}\u{fe0f}\u{200d}\u{26a7}\u{fe0f}",
                "1f3f3-fe0f-200d-26a7-fe0f",
                "cee21e3523daa7c0.svg",
            ),
            // eye_in_speech_bubble, as the data table writes it
            (
                "\u{1f441}\u{200d}\u{1f5e8}",
                "1f441-200d-1f5e8",
                "339a006319d83b7f.svg",
            ),
            // one: no joiner, so the selector goes
            ("1\u{fe0f}\u{20e3}", "31-20e3", "83f7cb2c2f4230cd.svg"),
            // man_technologist_tone3
            (
                "\u{1f468}\u{1f3fd}\u{200d}\u{1f4bb}",
                "1f468-1f3fd-200d-1f4bb",
                "003b20501e13a062.svg",
            ),
            // woman_lifting_weights_tone2
            (
                "\u{1f3cb}\u{1f3fc}\u{200d}\u{2640}\u{fe0f}",
                "1f3cb-1f3fc-200d-2640-fe0f",
                "159127b418011d7f.svg",
            ),
            // handshake_tone1_tone2
            (
                "\u{1faf1}\u{1f3fb}\u{200d}\u{1faf2}\u{1f3fc}",
                "1faf1-1f3fb-200d-1faf2-1f3fc",
                "a4d2bd3be958c201.svg",
            ),
            // people_holding_hands_tone1_tone2
            (
                "\u{1f9d1}\u{1f3fb}\u{200d}\u{1f91d}\u{200d}\u{1f9d1}\u{1f3fc}",
                "1f9d1-1f3fb-200d-1f91d-200d-1f9d1-1f3fc",
                "d615dc174bd1b5e3.svg",
            ),
        ];
        for (text, key, file) in cases {
            assert_eq!(emoji_asset_key(text, &mut [0; LONGEST_KEY]), Some(key));
            assert_eq!(emoji_file(text), Some(file), "{key}");
        }
        // A joined sequence is looked up verbatim: the fully qualified eye in speech bubble has no file of its own.
        assert_eq!(
            emoji_asset_key(
                "\u{1f441}\u{fe0f}\u{200d}\u{1f5e8}\u{fe0f}",
                &mut [0; LONGEST_KEY]
            ),
            Some("1f441-fe0f-200d-1f5e8-fe0f")
        );
        assert_eq!(
            emoji_file("\u{1f441}\u{fe0f}\u{200d}\u{1f5e8}\u{fe0f}"),
            None
        );
        // Without its trailing selector face_in_clouds is not in the table either.
        assert_eq!(emoji_file("\u{1f636}\u{200d}\u{1f32b}"), None);
    }

    #[test]
    fn trade_mark_copyright_and_registered_are_text() {
        for text in super::TEXT_ONLY_EMOJI {
            assert_eq!(emoji_file(text), None, "{text}");
            assert_eq!(emoji_prefix(text), None, "{text}");
        }
    }

    /// The asset modules the bundle numbers in exponent form (`358e3`) are in the table.
    #[test]
    fn round_module_ids_are_in_the_table() {
        assert_eq!(
            emoji_file("\u{1f44a}\u{1f3ff}"),
            Some("0354c14d9ada71d5.svg")
        );
        assert_eq!(
            emoji_file("\u{1faf0}\u{1f3fd}"),
            Some("28ae0f2f2420b1f2.svg")
        );
    }

    /// A Unicode 17 emoji of build 685495: module 13474 lists it in People after face_with_bags_under_eyes, and map
    /// 584544 gives it asset module 660910.
    #[test]
    fn unicode_17_distorted_face_is_one_emoji_with_its_asset_name_and_category() {
        let face = "\u{1faea}";
        assert_eq!(emoji_prefix(&format!("{face} hi")), Some(face.len()));
        assert_eq!(emoji_file(face), Some("cae3c3e936cbcc29.svg"));
        let emoji = super::emoji_by_name("distorted_face").expect("distorted_face");
        assert_eq!(emoji.surrogates, face);
        assert_eq!(emoji.sprite, Some(90));
        let emojis = super::emoji_data::EMOJIS;
        let index = emojis
            .iter()
            .position(|emoji| emoji.surrogates == face)
            .unwrap();
        assert_eq!(emojis[index - 1].names[0], "face_with_bags_under_eyes");
        let category = super::emoji_data::CATEGORIES
            .iter()
            .find(|(_, start, end)| (usize::from(*start)..usize::from(*end)).contains(&index))
            .map(|(name, _, _)| *name);
        assert_eq!(category, Some("people"));
    }

    /// Unicode 17 sequences with joiners and skin tones are one emoji each, with their own file and name.
    #[test]
    fn unicode_17_joined_and_toned_sequences_are_one_emoji_each() {
        let cases = [
            (
                "\u{1f9d1}\u{1f3fb}\u{200d}\u{1f430}\u{200d}\u{1f9d1}\u{1f3fc}",
                "people_with_bunny_ears_tone1_tone2",
                "2bc7cd9f3c917357.svg",
            ),
            (
                "\u{1f468}\u{1f3ff}\u{200d}\u{1faef}\u{200d}\u{1f468}\u{1f3fb}",
                "men_wrestling_tone5_tone1",
                "efd35bd001740da2.svg",
            ),
            (
                "\u{1f9d1}\u{1f3fd}\u{200d}\u{1fa70}",
                "ballet_dancer_tone3",
                "7ed63d0e7388729d.svg",
            ),
            (
                "\u{1f93c}\u{1f3fe}",
                "people_wrestling_tone4",
                "53cec65d970cc7e1.svg",
            ),
            (
                "\u{1f46f}\u{1f3fb}\u{200d}\u{2640}\u{fe0f}",
                "women_with_bunny_ears_tone1",
                "fdb0c76153d8960d.svg",
            ),
        ];
        for (text, name, file) in cases {
            assert_eq!(
                emoji_prefix(&format!("{text}!")),
                Some(text.len()),
                "{name}"
            );
            assert_eq!(emoji_file(text), Some(file), "{name}");
            assert_eq!(
                super::emoji_by_name(name).map(|emoji| emoji.surrogates),
                Some(text)
            );
        }
        // The new base emoji takes the five tones in tone order.
        let ballet = super::emoji_by_name("ballet_dancer").expect("ballet_dancer");
        assert!(ballet.has_diversity);
        let tones: Vec<&str> = ballet
            .diversity_children
            .iter()
            .map(|&child| super::emoji_data::EMOJIS[usize::from(child)].names[0])
            .collect();
        assert_eq!(
            tones,
            [
                "ballet_dancer_tone1",
                "ballet_dancer_tone2",
                "ballet_dancer_tone3",
                "ballet_dancer_tone4",
                "ballet_dancer_tone5"
            ]
        );
    }

    #[test]
    fn emoji_prefix_takes_a_whole_joined_sequence() {
        let clouds = "\u{1f636}\u{200d}\u{1f32b}\u{fe0f}";
        assert_eq!(emoji_prefix(&format!("{clouds} hi")), Some(clouds.len()));
    }

    #[test]
    fn text_presentation_bmp_characters_stay_text_without_vs16() {
        // Module 7584 `E` / `A`: arrows and other text-default BMP symbols only become emoji with `\uFE0F`,
        // and `\uFE0E` forces text presentation even for emoji-default characters.
        assert_eq!(emoji_prefix("\u{2197}"), None);
        assert_eq!(emoji_prefix("\u{2197}\u{fe0e}"), None);
        assert_eq!(emoji_prefix("\u{2197}\u{fe0f}"), Some(6));
        assert_eq!(emoji_prefix("\u{2764}"), None);
        assert_eq!(emoji_prefix("\u{2764}\u{fe0e}"), None);
        assert_eq!(emoji_prefix("\u{2764}\u{fe0f}"), Some(6));
        assert_eq!(emoji_prefix("\u{2b50}"), Some(3));
        assert_eq!(emoji_prefix("\u{2b50}\u{fe0e}"), None);
        assert_eq!(emoji_prefix("\u{1f600}\u{fe0e}"), None);
        // Every non-ASCII, non-text-only emoji surrogate in module 13474 still matches its full length.
        for emoji in super::emoji_data::EMOJIS {
            if super::TEXT_ONLY_EMOJI.contains(&emoji.surrogates)
                || emoji.surrogates.starts_with(|c: char| c.is_ascii())
            {
                continue;
            }
            assert_eq!(
                emoji_prefix(emoji.surrogates),
                Some(emoji.surrogates.len()),
                "{}",
                emoji.names[0]
            );
        }
    }

    #[test]
    fn values_match_the_captured_dom() {
        assert_eq!(Theme::Darker.color("--background-base-lowest"), 0x121214ff);
        assert_eq!(Theme::Darker.color("--background-base-lower"), 0x1a1a1eff);
        assert_eq!(Theme::Darker.color("--text-default"), 0xefeff1ff);
    }

    #[test]
    fn themes_differ() {
        let name = "--background-base-lowest";
        assert_ne!(Theme::Light.color(name), Theme::Darker.color(name));
    }

    /// Debug builds stop on an unknown token; release builds fall back (`an_unknown_token_falls_back_...`).
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "unknown design token")]
    fn unknown_token_panics() {
        Theme::Dark.color("--nope");
    }
}
