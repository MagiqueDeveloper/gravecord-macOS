//! gravecord's own messages in the languages other than en-US. Each language is compressed in the exe, and the first
//! message asked for in it unpacks that one language: the others cost no memory.
//!
//! Unpacked, a language is lines of catalog values. The first ones are the values of the own keys, in the order of
//! [`KEYS`] and empty where the language has none, so the keys are only once in the exe. Behind them stand the messages
//! that the official catalog of the language has only in English, as `<key> <value>` sorted by key.

use crate::{Message, OWN_EN_US_JSON, ParsedCache, locale_data};
use std::cmp::Ordering;
use std::sync::OnceLock;

// `KEYS`, where each own key starts in `OWN_EN_US_JSON`, sorted by key, and `LANGUAGES`.
include!(concat!(env!("OUT_DIR"), "/own.rs"));

/// The own messages of a language, as the exe holds them.
pub(crate) struct Language {
    pub(crate) locale: &'static str,
    packed: &'static [u8],
    /// The bytes it unpacks to.
    length: usize,
    texts: OnceLock<Option<Texts>>,
}

/// The own messages of a language, unpacked.
pub(crate) struct Texts {
    formatters: &'static locale_data::Formatters,
    text: Box<str>,
    /// Where each line starts, and where one more would.
    starts: Box<[u32]>,
    parsed: ParsedCache,
}

/// The own messages of a locale other than en-US, whose own messages are in its catalog.
pub(crate) fn own(locale: &str) -> Option<&'static Texts> {
    let language = LANGUAGES.iter().find(|language| language.locale == locale)?;
    let read = || {
        let texts = Texts::unpack(language);
        if texts.is_none() {
            tracing::error!("the own messages of {locale} do not unpack");
        }
        texts
    };
    language.texts.get_or_init(read).as_ref()
}

fn key_at(index: usize) -> &'static str {
    let rest = &OWN_EN_US_JSON[KEYS[index] as usize..];
    rest.split_once('"').map_or(rest, |(key, _)| key)
}

impl Texts {
    fn unpack(language: &Language) -> Option<Texts> {
        let text = zstd::bulk::decompress(language.packed, language.length).ok()?;
        let text = String::from_utf8(text).ok()?.into_boxed_str();
        let ends = text.bytes().enumerate().filter(|(_, byte)| *byte == b'\n');
        let mut starts = Vec::with_capacity(ends.clone().count() + 1);
        starts.push(0);
        starts.extend(ends.map(|(at, _)| at as u32 + 1));
        (starts.len() > KEYS.len()).then(|| Texts {
            formatters: locale_data::formatters(language.locale),
            text,
            starts: starts.into_boxed_slice(),
            parsed: ParsedCache::default(),
        })
    }

    fn line(&self, index: usize) -> &str {
        &self.text[self.starts[index] as usize..self.starts[index + 1] as usize - 1]
    }

    /// The key and the value of a line.
    fn entry(&self, index: usize) -> (&str, &str) {
        if index < KEYS.len() {
            (key_at(index), self.line(index))
        } else {
            self.line(index).split_once(' ').unwrap_or_default()
        }
    }

    #[cfg(test)]
    pub(crate) fn get(&self, key: &str) -> Option<&Message> {
        self.get_with_key(key).map(|(_, message)| message)
    }

    /// The message of a key, with a copy of the key that lives as long.
    pub(crate) fn get_with_key(&self, key: &str) -> Option<(&str, &Message)> {
        // Only an own key has a dot.
        let (mut low, mut high) =
            if key.contains('.') { (0, KEYS.len()) } else { (KEYS.len(), self.starts.len() - 1) };
        while low < high {
            let middle = low.midpoint(high);
            let (known, raw) = self.entry(middle);
            match known.cmp(key) {
                Ordering::Less => low = middle + 1,
                Ordering::Greater => high = middle,
                Ordering::Equal => {
                    let parse = || Message::parse(raw, self.formatters);
                    return Some((known, self.parsed.get_or_insert(middle as u32, parse)?));
                }
            }
        }
        None
    }

    /// Every key that has a message.
    #[cfg(test)]
    pub(crate) fn keys(&self) -> impl Iterator<Item = &str> {
        (0..self.starts.len() - 1)
            .map(|index| self.entry(index))
            .filter_map(|(key, raw)| (!raw.is_empty()).then_some(key))
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_unpacks_by_itself() {
        for language in &LANGUAGES {
            let texts = Texts::unpack(language).unwrap();
            let held = texts.text.len() + size_of_val(&*texts.starts);
            println!("{}: {} bytes in the exe, {held} unpacked", language.locale, language.packed.len());
            assert!(language.packed.len() < 90_000 && held < 500_000, "{}", language.locale);
            assert_eq!(texts.parsed.len(), 0);
            let (key, _) = texts.get_with_key("splash.starting").unwrap();
            assert_eq!(key, "splash.starting");
            assert_eq!(texts.parsed.len(), 1);
            for none in ["", "a", "a.a", "zz.zz", "AAAAAA", "zzzzzz"] {
                assert!(texts.get_with_key(none).is_none(), "{none:?}");
            }
        }
    }

    #[test]
    fn a_damaged_language_has_no_texts() {
        let whole = LANGUAGES.first().unwrap();
        let language = |packed, length| Language { locale: "de", packed, length, texts: OnceLock::new() };
        assert!(Texts::unpack(&language(whole.packed, whole.length)).is_some());
        assert!(Texts::unpack(&language(&whole.packed[..whole.packed.len() / 2], whole.length)).is_none());
        assert!(Texts::unpack(&language(whole.packed, whole.length / 2)).is_none());
    }
}
