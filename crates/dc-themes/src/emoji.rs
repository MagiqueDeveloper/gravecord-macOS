//! The rules of a theme that draws other pictures for Discord's emoji, as EmojiReplace does: each names an emoji by the
//! file of its picture (`.emoji[src='/assets/<hash>.svg']`, or the same file in a `style` attribute) and gives it
//! another picture with `content`.

use dc_tokens::EmojiIndex;

/// The class of the emoji button's face in the official client. A theme gives it a sheet of its own, laid out as
/// Discord's: 20 faces to a row.
const BUTTON_CLASS: &str = "sprite_SjG8Ug";

/// The other pictures of the active stylesheets, by emoji (an index of `dc_tokens::emoji_data::EMOJIS`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmojiRules {
    /// What every address begins with.
    prefix: Box<str>,
    /// The emoji, sorted, each with the end of its address in `rest`; one begins where the one before it ends.
    entries: Box<[(u16, u32)]>,
    /// The addresses without `prefix`, one after the other.
    rest: Box<str>,
    /// The sheet of faces the emoji button shows.
    pub button: Option<Box<str>>,
    /// How many rules name a picture Discord's table does not have.
    pub unknown: usize,
}

impl EmojiRules {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.button.is_none()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// The heap the table holds, in bytes.
    pub fn bytes(&self) -> usize {
        self.prefix.len()
            + size_of_val(&*self.entries)
            + self.rest.len()
            + self.button.as_ref().map_or(0, |button| button.len())
    }

    /// The address of the picture `emoji` has.
    pub fn picture(&self, emoji: u16) -> Option<String> {
        let at = self
            .entries
            .binary_search_by_key(&emoji, |(emoji, _)| *emoji)
            .ok()?;
        let from = at.checked_sub(1).map_or(0, |before| self.entries[before].1);
        let rest = &self.rest[from as usize..self.entries[at].1 as usize];
        Some(format!("{}{rest}", self.prefix))
    }

    pub fn has(&self, emoji: u16) -> bool {
        self.entries
            .binary_search_by_key(&emoji, |(emoji, _)| *emoji)
            .is_ok()
    }
}

struct Picture {
    emoji: u16,
    important: bool,
    order: usize,
    url: String,
}

/// Takes the emoji rules out of the sheets as they are read.
#[derive(Default)]
pub(crate) struct Collector {
    /// Made for the first such rule: most themes have none.
    index: Option<EmojiIndex>,
    pictures: Vec<Picture>,
    button: Option<(bool, String)>,
    unknown: usize,
}

impl Collector {
    /// Whether a rule with this selector is one of these, so no other part of the theme reads it.
    pub(crate) fn names_emoji(selector: &str) -> bool {
        files(selector).next().is_some()
    }

    pub(crate) fn names_button(selector: &str) -> bool {
        selector
            .split(',')
            .any(|part| part.trim().strip_prefix('.') == Some(BUTTON_CLASS))
    }

    /// Reads a rule's declarations; `url` is what they give the element as its picture.
    pub(crate) fn emoji(&mut self, selector: &str, url: &str, important: bool) {
        let index = self.index.get_or_insert_with(EmojiIndex::new);
        // The selectors of a rule name the same file once for every class.
        let mut last = "";
        for file in files(selector) {
            if file == last {
                continue;
            }
            last = file;
            match index.of_file(file) {
                Some(emoji) => self.pictures.push(Picture {
                    emoji,
                    important,
                    order: self.pictures.len(),
                    url: url.to_owned(),
                }),
                None => self.unknown += 1,
            }
        }
    }

    pub(crate) fn button(&mut self, url: &str, important: bool) {
        if important || !self.button.as_ref().is_some_and(|(held, _)| *held) {
            self.button = Some((important, url.to_owned()));
        }
    }

    pub(crate) fn finish(mut self) -> EmojiRules {
        // The last of several rules for one emoji holds, an `!important` one before any other.
        self.pictures.sort_unstable_by_key(|picture| {
            (
                picture.emoji,
                !picture.important,
                std::cmp::Reverse(picture.order),
            )
        });
        self.pictures.dedup_by_key(|picture| picture.emoji);
        let mut prefix = self
            .pictures
            .first()
            .map_or("", |picture| picture.url.as_str());
        for picture in &self.pictures {
            let shared = prefix
                .char_indices()
                .zip(picture.url.chars())
                .find(|((_, a), b)| a != b)
                .map_or(prefix.len().min(picture.url.len()), |((at, _), _)| at);
            prefix = &prefix[..shared];
        }
        let mut entries = Vec::with_capacity(self.pictures.len());
        let mut rest = String::with_capacity(
            self.pictures
                .iter()
                .map(|picture| picture.url.len() - prefix.len())
                .sum(),
        );
        for picture in &self.pictures {
            rest.push_str(&picture.url[prefix.len()..]);
            entries.push((picture.emoji, rest.len() as u32));
        }
        EmojiRules {
            prefix: prefix.into(),
            entries: entries.into(),
            rest: rest.into(),
            button: self.button.map(|(_, url)| url.into()),
            unknown: self.unknown,
        }
    }
}

/// The picture files a selector names in its attributes. A class written `DISABLED...` matches nothing: the author of
/// EmojiReplace switches rules off that way.
fn files(selector: &str) -> impl Iterator<Item = &str> {
    selector.split("/assets/").skip(1).filter_map(move |after| {
        let end = after.find(['\'', '"', '\\', ')'])?;
        let file = &after[..end];
        // Where this file's selector begins: after the comma before it.
        let at = after.as_ptr() as usize - selector.as_ptr() as usize;
        let own = selector[..at]
            .rsplit(',')
            .next()
            .unwrap_or_default()
            .trim_start();
        let named = own.contains("[src") || own.contains("[style");
        (named && file.ends_with(".svg") && !own.starts_with(".DISABLED")).then_some(file)
    })
}

#[cfg(test)]
mod tests {
    use super::EmojiRules;
    use crate::compile_stylesheets;
    use dc_tokens::{EmojiIndex, Theme, emoji_by_name, emoji_file};

    fn rules(sheets: &[&str]) -> EmojiRules {
        EmojiRules::clone(&compile_stylesheets(sheets, Theme::Darker).emoji)
    }

    fn file(name: &str) -> &'static str {
        emoji_file(emoji_by_name(name).unwrap().surrogates).unwrap()
    }

    fn picture(rules: &EmojiRules, name: &str) -> Option<String> {
        rules.picture(EmojiIndex::new().of_file(file(name)).unwrap())
    }

    /// A rule as EmojiReplace writes it.
    fn rule(name: &str, url: &str) -> String {
        let file = file(name);
        format!(
            "/* {name} */\n.image__1859b[src='/assets/{file}'], .image__1859b[style*='background-image: \
             url(\"/assets/{file}\")'], \n.emoji[src='/assets/{file}'], .emoji[style*='background-image: \
             url(\"/assets/{file}\")'] {{\n\tbackground: transparent !important;\n\tcontent: url(\"{url}\") \
             !important;\n}}\n\n"
        )
    }

    #[test]
    fn a_rule_gives_its_emoji_another_picture() {
        let sheet = rule("grinning", "https://pictures.test/set/people/grinning.png")
            + &rule("fire", "https://pictures.test/set/nature/fire.png");
        let read = rules(&[&sheet]);
        assert_eq!(read.len(), 2);
        assert_eq!(read.unknown, 0);
        assert_eq!(
            picture(&read, "grinning").as_deref(),
            Some("https://pictures.test/set/people/grinning.png")
        );
        assert_eq!(
            picture(&read, "fire").as_deref(),
            Some("https://pictures.test/set/nature/fire.png")
        );
        assert_eq!(picture(&read, "heart"), None);
        assert_eq!(&*read.prefix, "https://pictures.test/set/");
        assert_eq!(
            read.bytes(),
            26 + 2 * 8 + "people/grinning.pngnature/fire.png".len()
        );
    }

    #[test]
    fn a_theme_without_such_rules_has_an_empty_table() {
        let read = rules(&[
            ":root { --brand-500: red; } .emoji { width: 2em; } .a[src='/assets/x.png'] { color: red; }",
        ]);
        assert!(read.is_empty());
        assert_eq!(read.bytes(), 0);
        assert_eq!(read, EmojiRules::default());
    }

    /// The other parts of the theme are read as before around them.
    #[test]
    fn the_rules_beside_them_still_count() {
        let sheet = format!(
            ":root {{ --one: #010203; }} {} :root {{ --two: #040506; }}",
            rule("fire", "https://pictures.test/fire.png")
        );
        let theme = compile_stylesheets(&[&sheet], Theme::Darker);
        assert_eq!(theme.tokens.get("--one"), Some(&0x0102_03ff));
        assert_eq!(theme.tokens.get("--two"), Some(&0x0405_06ff));
        assert_eq!(theme.emoji.len(), 1);
    }

    #[test]
    fn a_later_rule_wins_and_an_important_one_over_it() {
        let important = |url: &str| rule("fire", url);
        let plain = |url: &str| important(url).replace(" !important", "");
        let last = rules(&[
            &important("https://a.test/1.png"),
            &important("https://b.test/2.png"),
        ]);
        assert_eq!(
            picture(&last, "fire").as_deref(),
            Some("https://b.test/2.png")
        );
        let kept = rules(&[
            &important("https://a.test/1.png"),
            &plain("https://b.test/2.png"),
        ]);
        assert_eq!(
            picture(&kept, "fire").as_deref(),
            Some("https://a.test/1.png")
        );
        assert_eq!(kept.len(), 1);
    }

    #[test]
    fn rules_switched_off_or_for_unknown_files_change_nothing() {
        let off = rule("fire", "https://a.test/1.png")
            .replace("\n.", "\n.DISABLED")
            .replace(", .", ", .DISABLED");
        assert!(rules(&[&off]).is_empty());
        let unknown =
            rule("fire", "https://a.test/1.png").replace(file("fire"), "0000000000000000.svg");
        let read = rules(&[&unknown]);
        assert!(read.is_empty());
        assert_eq!(read.unknown, 1);
    }

    #[test]
    fn only_https_pictures_are_taken() {
        for url in [
            "http://a.test/1.png",
            "javascript:alert(1)",
            "file:///c:/1.png",
            "/1.png",
        ] {
            assert!(rules(&[&rule("fire", url)]).is_empty(), "{url}");
        }
    }

    #[test]
    fn rules_in_a_media_query_that_does_not_match_are_left_out() {
        let fire = rule("fire", "https://a.test/1.png");
        assert!(rules(&[&format!("@media print {{ {fire} }}")]).is_empty());
        assert_eq!(rules(&[&format!("@media screen {{ {fire} }}")]).len(), 1);
    }

    #[test]
    fn the_emoji_button_takes_the_sheet_of_the_theme() {
        let sheet = ".sprite_SjG8Ug { -webkit-mask: none !important; } .sprite_SjG8Ug {\n\tbackground-image: \
                     url(\"https://pictures.test/picker.png\") !important;\n}";
        let read = rules(&[sheet]);
        assert_eq!(
            read.button.as_deref(),
            Some("https://pictures.test/picker.png")
        );
        assert!(!read.is_empty());
        // The name the button had before.
        assert_eq!(rules(&[&sheet.replace("sprite_SjG8Ug", "sprite__04eed")]), read);
    }

    /// `GRAVECORD_TEST_EMOJI_SHEETS` names a folder with the sheets of one set: how many rules are read, how many
    /// name a file the table does not have, and what the table holds.
    #[test]
    fn a_whole_set_is_read_when_given() {
        let Ok(folder) = std::env::var("GRAVECORD_TEST_EMOJI_SHEETS") else {
            return;
        };
        let sheets: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect();
        let refs: Vec<&str> = sheets.iter().map(String::as_str).collect();
        let started = std::time::Instant::now();
        let read = rules(&refs);
        println!(
            "{} bytes of css: {} emoji, {} unknown, {} bytes, prefix {:?}, button {:?}, {:?}",
            refs.iter().map(|sheet| sheet.len()).sum::<usize>(),
            read.len(),
            read.unknown,
            read.bytes(),
            read.prefix,
            read.button,
            started.elapsed()
        );
        assert!(read.len() > 2500);
    }
}
