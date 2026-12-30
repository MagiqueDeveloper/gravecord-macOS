//! MessageLogger's `diffUtils.ts` (Vencord `src/plugins/messageLogger`, GPL-3.0-or-later): what an edit took out of a
//! message and what it put in, word by word. A mention, custom emoji, timestamp, link or emoji is one piece. The
//! longest run of common pieces wins, a word weighing at least 16 and a space or a sign 1, so words line up rather
//! than the spaces between them. A changed word that keeps more than half of its letters is compared letter by letter,
//! and changes with nothing but spaces between them become one.
//!
//! `diffWouldBreakMarkdown`: a text with formatting (bold, code, a heading, a list, a named link…) has no comparison, as
//! its parts would be read as markdown one by one.

use regex::Regex;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::LazyLock;

/// `MAX_DP_CELLS`: past it the changed stretch is one removal and one addition.
const MAX_CELLS: usize = 250_000;

/// How many comparisons are kept: a message on screen asks for its own on every frame.
const KEPT: usize = 256;

/// `DiffPart["type"]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Part {
    Added,
    Removed,
    Unchanged,
}

pub(super) type Parts = Vec<(Part, String)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    Word,
    Space,
    Punct,
    Atomic,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Token<'a> {
    text: &'a str,
    kind: Piece,
}

impl Token<'_> {
    /// `tokenWeight`, over the UTF-16 length.
    fn weight(&self) -> u32 {
        match self.kind {
            Piece::Space | Piece::Punct => 1,
            Piece::Word | Piece::Atomic => {
                (self.text.encode_utf16().count() as u32 * 4).max(16)
            }
        }
    }
}

struct Rules {
    discord: Regex,
    url: Regex,
    keycap: Regex,
    word: Regex,
    space: Regex,
    other: Regex,
    punct: Regex,
    grapheme: Regex,
}

/// The original's patterns, each held to the start of what is left (its `y` flag).
static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let rule = |pattern: &str| Regex::new(pattern).expect("a fixed pattern");
    Rules {
        discord: rule(concat!(
            r"^<(?:a?:[0-9A-Za-z_]+:[0-9]+|(?:@!?|@&|#)[0-9]+|t:-?[0-9]+(?::[tTdDfFR])?",
            r"|/[0-9A-Za-z_ -]+:[0-9]+|id:[0-9A-Za-z_-]+)>"
        )),
        url: rule(r"^https?://[^\s<>]+"),
        keycap: rule(r"^[0-9#*]\x{FE0F}?\x{20E3}"),
        word: rule(r"^[\p{L}\p{N}_][\p{L}\p{N}_\p{M}]*(?:['’][\p{L}\p{N}_][\p{L}\p{N}_\p{M}]*)*"),
        space: rule(r"^(?:\r?\n|[^\S\r\n]+)"),
        other: rule(r"^[^\p{L}\p{N}_\s\x00-\x7F]+"),
        punct: rule(r"^\p{P}+$"),
        // A flag's two letters, else a character with its marks, skin tone and what a joiner ties to it.
        grapheme: rule(concat!(
            r"(?s)[\x{1F1E6}-\x{1F1FF}]{2}",
            r"|.(?:[\p{M}\x{1F3FB}-\x{1F3FF}\x{E0020}-\x{E007F}]|\x{200D}.)*"
        )),
    }
});

/// `Intl.Segmenter`'s graphemes.
fn graphemes(text: &str) -> impl Iterator<Item = &str> {
    RULES.grapheme.find_iter(text).map(|found| found.as_str())
}

/// `trimUrl`: the signs that end a sentence, and a bracket the address never opened, are not part of it.
fn trim_url(url: &str) -> &str {
    let unopened = |text: &str, open: char, close: char| {
        text.matches(close).count() > text.matches(open).count()
    };
    let mut rest = url;
    while let Some(last) = rest.chars().next_back() {
        let drop = match last {
            '.' | ',' | '!' | '?' | ';' | ':' | '\'' | '"' => true,
            ')' => unopened(rest, '(', ')'),
            ']' => unopened(rest, '[', ']'),
            _ => false,
        };
        if !drop {
            break;
        }
        rest = &rest[..rest.len() - last.len_utf8()];
    }
    rest
}

/// `tokenizeMessage`.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let rules = &*RULES;
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(first) = rest.chars().next() {
        let found = |rule: &Regex| rule.find(rest).map(|found| found.as_str());
        let url = || {
            let url = trim_url(found(&rules.url)?);
            (url.len() > url.find("://")? + 3).then_some(url)
        };
        let (text, kind) = if let Some(token) = found(&rules.discord)
            .or_else(url)
            .or_else(|| found(&rules.keycap))
        {
            (token, Piece::Atomic)
        } else if let Some(word) = found(&rules.word) {
            (word, Piece::Word)
        } else if let Some(space) = found(&rules.space) {
            (space, Piece::Space)
        } else if let Some(run) = found(&rules.other) {
            out.extend(graphemes(run).map(|text| Token {
                text,
                kind: if rules.punct.is_match(text) {
                    Piece::Punct
                } else {
                    Piece::Atomic
                },
            }));
            rest = &rest[run.len()..];
            continue;
        } else {
            (&rest[..first.len_utf8()], Piece::Punct)
        };
        out.push(Token { text, kind });
        rest = &rest[text.len()..];
    }
    out
}

/// `diffSequence`: the common start and end, and between them the heaviest common run.
fn sequence<'a>(
    old: &[Token<'a>],
    new: &[Token<'a>],
    weight: impl Fn(&Token<'a>) -> u32,
) -> Vec<(Part, Token<'a>)> {
    let shorter = old.len().min(new.len());
    let prefix = (0..shorter)
        .take_while(|&at| old[at].text == new[at].text)
        .count();
    let suffix = (0..shorter - prefix)
        .take_while(|&at| old[old.len() - 1 - at].text == new[new.len() - 1 - at].text)
        .count();
    let same = |range: Range<usize>| old[range].iter().map(|token| (Part::Unchanged, *token));
    let mut out: Vec<(Part, Token<'a>)> = same(0..prefix).collect();
    let (a, b) = (
        &old[prefix..old.len() - suffix],
        &new[prefix..new.len() - suffix],
    );
    if a.is_empty() || b.is_empty() || a.len() * b.len() > MAX_CELLS {
        out.extend(a.iter().map(|token| (Part::Removed, *token)));
        out.extend(b.iter().map(|token| (Part::Added, *token)));
    } else {
        let columns = b.len() + 1;
        let mut table = vec![0u32; (a.len() + 1) * columns];
        for i in 1..=a.len() {
            let gain = weight(&a[i - 1]);
            let (row, above) = (i * columns, (i - 1) * columns);
            for j in 1..=b.len() {
                table[row + j] = if a[i - 1].text == b[j - 1].text {
                    table[above + j - 1] + gain
                } else {
                    table[above + j].max(table[row + j - 1])
                };
            }
        }
        let (mut i, mut j) = (a.len(), b.len());
        let mut back = Vec::new();
        while i > 0 || j > 0 {
            if i > 0 && j > 0 && a[i - 1].text == b[j - 1].text {
                back.push((Part::Unchanged, a[i - 1]));
                i -= 1;
                j -= 1;
            } else if j > 0
                && (i == 0 || table[i * columns + j - 1] >= table[(i - 1) * columns + j])
            {
                back.push((Part::Added, b[j - 1]));
                j -= 1;
            } else {
                back.push((Part::Removed, a[i - 1]));
                i -= 1;
            }
        }
        out.extend(back.into_iter().rev());
    }
    out.extend(same(old.len() - suffix..old.len()));
    out
}

fn push(parts: &mut Parts, part: Part, text: &str) {
    if text.is_empty() {
        return;
    }
    match parts.last_mut() {
        Some((last, joined)) if *last == part => joined.push_str(text),
        _ => parts.push((part, text.to_owned())),
    }
}

fn join(tokens: &[Token]) -> String {
    tokens.iter().map(|token| token.text).collect()
}

/// `splitGraphemes`.
fn letters(text: &str) -> Vec<Token<'_>> {
    graphemes(text)
        .map(|text| Token {
            text,
            kind: Piece::Punct,
        })
        .collect()
}

/// `refineEdit`: a changed word against the word it became, letter by letter, when more than half of it stays.
fn refine(removed: &[Token], added: &[Token]) -> Option<Parts> {
    let plain = |tokens: &[Token]| {
        tokens
            .iter()
            .all(|token| matches!(token.kind, Piece::Word | Piece::Punct))
            && tokens.iter().any(|token| token.kind == Piece::Word)
    };
    if !plain(removed) || !plain(added) {
        return None;
    }
    let (old, new) = (join(removed), join(added));
    let (old, new) = (letters(&old), letters(&new));
    let mut kept = 0;
    let mut parts = Parts::new();
    for (part, token) in sequence(&old, &new, |_| 1) {
        kept += usize::from(part == Part::Unchanged);
        push(&mut parts, part, token.text);
    }
    (kept * 2 > old.len().max(new.len())).then_some(parts)
}

enum Segment<'a> {
    Unchanged(Vec<Token<'a>>),
    Edit {
        removed: Vec<Token<'a>>,
        added: Vec<Token<'a>>,
        refined: Option<Parts>,
    },
}

/// `createWordDiff(old, new)`.
fn compare(old: &str, new: &str) -> Parts {
    if old == new {
        let mut parts = Parts::new();
        push(&mut parts, Part::Unchanged, old);
        return parts;
    }
    let mut segments: Vec<Segment> = Vec::new();
    for (part, token) in sequence(&tokens(old), &tokens(new), Token::weight) {
        match (part, segments.last_mut()) {
            (Part::Unchanged, Some(Segment::Unchanged(tokens))) => tokens.push(token),
            (Part::Unchanged, _) => segments.push(Segment::Unchanged(vec![token])),
            (Part::Removed, Some(Segment::Edit { removed, .. })) => removed.push(token),
            (Part::Added, Some(Segment::Edit { added, .. })) => added.push(token),
            (part, _) => {
                let (removed, added) = if part == Part::Removed {
                    (vec![token], Vec::new())
                } else {
                    (Vec::new(), vec![token])
                };
                segments.push(Segment::Edit {
                    removed,
                    added,
                    refined: None,
                });
            }
        }
    }
    let mut merged: Vec<Segment> = Vec::new();
    for mut segment in segments {
        if let Segment::Edit {
            removed,
            added,
            refined,
        } = &mut segment
        {
            *refined = refine(removed, added);
            // Two edits with only spaces between them are one.
            if refined.is_none()
                && let [
                    ..,
                    Segment::Edit {
                        removed: earlier_removed,
                        added: earlier_added,
                        refined: None,
                    },
                    Segment::Unchanged(between),
                ] = merged.as_mut_slice()
                && between
                    .iter()
                    .all(|token| token.kind == Piece::Space && !token.text.contains('\n'))
            {
                earlier_removed.extend_from_slice(between);
                earlier_removed.append(removed);
                earlier_added.append(between);
                earlier_added.append(added);
                merged.pop();
                continue;
            }
        }
        merged.push(segment);
    }
    let mut parts = Parts::new();
    for segment in &merged {
        match segment {
            Segment::Unchanged(tokens) => push(&mut parts, Part::Unchanged, &join(tokens)),
            Segment::Edit {
                refined: Some(refined),
                ..
            } => {
                for (part, text) in refined {
                    push(&mut parts, *part, text);
                }
            }
            Segment::Edit { removed, added, .. } => {
                push(&mut parts, Part::Removed, &join(removed));
                push(&mut parts, Part::Added, &join(added));
            }
        }
    }
    parts
}

/// `diffWouldBreakMarkdown` for one of the two texts.
fn formatted(text: &str) -> bool {
    let marked = |spans: &[dc_markdown::Span]| {
        spans.iter().any(|span| {
            span.style != dc_markdown::Style::default()
                || matches!(&span.kind, dc_markdown::Kind::Link(url) if *url != span.text)
        })
    };
    dc_markdown::parse(text).iter().any(|block| match block {
        dc_markdown::Block::Paragraph(spans) => marked(spans),
        _ => true,
    })
}

/// The comparison of a message's text with the one that followed, or nothing where the original draws none.
pub(super) fn diff(old: &str, new: &str) -> Option<Rc<Parts>> {
    thread_local! {
        static DONE: RefCell<HashMap<u64, Option<Rc<Parts>>>> = RefCell::default();
    }
    let mut key = DefaultHasher::new();
    (old, new).hash(&mut key);
    let key = key.finish();
    if let Some(done) = DONE.with(|done| done.borrow().get(&key).cloned()) {
        return done;
    }
    let made = (!formatted(old) && !formatted(new)).then(|| Rc::new(compare(old, new)));
    DONE.with(|done| {
        let mut done = done.borrow_mut();
        if done.len() >= KEPT {
            done.clear();
        }
        done.insert(key, made.clone());
    });
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use Part::{Added, Removed, Unchanged};

    fn parts(old: &str, new: &str) -> Vec<(Part, String)> {
        compare(old, new)
    }

    fn expect(list: &[(Part, &str)]) -> Vec<(Part, String)> {
        list.iter()
            .map(|(part, text)| (*part, (*text).to_owned()))
            .collect()
    }

    #[test]
    fn a_message_is_compared_word_by_word() {
        assert_eq!(
            parts("watch", "watch this"),
            expect(&[(Unchanged, "watch"), (Added, " this")])
        );
        // Whole words, not the letters two words happen to share.
        assert_eq!(
            parts("see you today", "see you friday"),
            expect(&[(Unchanged, "see you "), (Removed, "today"), (Added, "friday")])
        );
        // Changes with only a space between them are one.
        assert_eq!(
            parts("a big dog ran", "a tiny cat ran"),
            expect(&[
                (Unchanged, "a "),
                (Removed, "big dog"),
                (Added, "tiny cat"),
                (Unchanged, " ran")
            ])
        );
        assert_eq!(parts("same", "same"), expect(&[(Unchanged, "same")]));
        assert!(parts("", "").is_empty());
    }

    #[test]
    fn a_word_that_mostly_stays_is_compared_by_letters() {
        assert_eq!(
            parts("recieve it", "receive it"),
            expect(&[
                (Unchanged, "rec"),
                (Removed, "i"),
                (Unchanged, "e"),
                (Added, "i"),
                (Unchanged, "ve it")
            ])
        );
    }

    #[test]
    fn mentions_links_and_emoji_stay_whole() {
        let texts: Vec<(&str, Piece)> = tokens("<@12> <a:x:1>, it's https://a.b/c). 1\u{20E3}👍🏽👨‍👩‍👧🇫🇷…")
            .into_iter()
            .map(|token| (token.text, token.kind))
            .collect();
        assert_eq!(
            texts,
            [
                ("<@12>", Piece::Atomic),
                (" ", Piece::Space),
                ("<a:x:1>", Piece::Atomic),
                (",", Piece::Punct),
                (" ", Piece::Space),
                ("it's", Piece::Word),
                (" ", Piece::Space),
                ("https://a.b/c", Piece::Atomic),
                (")", Piece::Punct),
                (".", Piece::Punct),
                (" ", Piece::Space),
                ("1\u{20E3}", Piece::Atomic),
                ("👍🏽", Piece::Atomic),
                ("👨‍👩‍👧", Piece::Atomic),
                ("🇫🇷", Piece::Atomic),
                ("…", Piece::Punct),
            ]
        );
    }

    #[test]
    fn a_text_with_formatting_has_no_comparison() {
        assert!(diff("plain", "plain text https://a.b").is_some());
        for text in ["**bold**", "`code`", "# head", "- row", "> said", "[name](https://a.b)"] {
            assert!(diff("plain", text).is_none(), "{text}");
            assert!(diff(text, "plain").is_none(), "{text}");
        }
    }
}
