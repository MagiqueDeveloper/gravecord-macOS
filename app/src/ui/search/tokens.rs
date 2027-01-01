//! The search box's tokens: the scanner of module 988665 with the rule table of module 224467 (`ea`), the value text
//! of `Rt` (module 822382) and the `FOCUS_SEARCH` prefill (module 586944 `ee`).
//!
//! The box holds plain text; the tokenizer says which stretches are a filter (`searchFilter_tknKcK`) or an answer
//! (`searchAnswer_tknKcK`) and what an answer stands for. The boxes, the suggestions and the request all read it.
//! A rule is tried at every offset, in table order; an answer rule only where the filter it follows ended; an answer
//! whose validator fails stays plain text.
use crate::editor::TokenSpan;
use chrono::{Datelike, Duration, Months, NaiveDate};
use dc_state::Id;
use std::borrow::Cow;
use std::ops::Range;

/// What the filters and answers are checked against (`validator`).
pub(crate) trait Names {
    /// `ANSWER_USERNAME_*`: whose tag this is (`findByTag`), `@me` the account itself.
    fn user(&self, value: &str) -> Option<Id>;
    /// `ANSWER_IN`: every channel or thread of that name (told apart like `getTextChannelNameDisambiguations`).
    fn channels(&self, name: &str) -> Vec<Id>;
    /// Whether the search has this filter (module 5990).
    fn offers(&self, _: Filter) -> bool {
        true
    }
    fn today(&self) -> NaiveDate {
        dc_state::local_time::local_now().date_naive()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Filter {
    From,
    Mentions,
    Has,
    LinkFrom,
    FileType,
    FileName,
    Before,
    On,
    After,
    In,
    Pinned,
    AuthorType,
}

/// `ea()` of module 224467, in table order: the message of each key and its English text, which is read in every
/// language, as old searches hold it.
const KEYS: [(Filter, &str, &str); 13] = [
    (Filter::From, "1TUdFo", "from"),
    (Filter::Mentions, "i96lO+", "mentions"),
    (Filter::Has, "CqCvir", "has"),
    (Filter::LinkFrom, "RpRAZD", "linkFrom"),
    (Filter::FileType, "TMNjFm", "fileType"),
    (Filter::FileName, "5xtLRC", "fileName"),
    (Filter::Before, "qZ+7BA", "before"),
    // `during` is the one written; `on` is read too.
    (Filter::On, "h2NzSd", "during"),
    (Filter::On, "tIxkOo", "on"),
    (Filter::After, "KSDx7M", "after"),
    (Filter::In, "WNpFHa", "in"),
    (Filter::Pinned, "0B74eY", "pinned"),
    (Filter::AuthorType, "us8IQi", "authorType"),
];

impl Filter {
    /// The filter as it is written before its colon, in the language of the interface.
    pub(crate) fn key(self) -> &'static str {
        KEYS.iter()
            .find(|(filter, _, _)| *filter == self)
            .map_or("", |(_, message, _)| dc_intl::t(message))
    }

    /// `av` of module 822382: the filters a day is picked for.
    pub(crate) fn is_date(self) -> bool {
        matches!(self, Self::Before | Self::On | Self::After)
    }
}

/// A word an answer can be: how it is sent and the message it is written as.
pub(crate) type Word = (&'static str, &'static str);

/// `Y()` of module 224467 in the order of its suggestions: what `has:` accepts.
pub(crate) const HAS: [Word; 9] = [
    ("image", "TNLcpx"),
    ("video", "XM9XGP"),
    ("link", "ZNR2fi"),
    ("file", "AV/v6i"),
    ("embed", "20uQR3"),
    ("sound", "F8Wf0e"),
    ("poll", "L4lxyE"),
    ("sticker", "PJgX2h"),
    ("snapshot", "nrpA5E"),
];
/// `K()`: what `authorType:` accepts.
pub(crate) const AUTHOR_TYPES: [Word; 3] = [
    ("user", "tPZo4p"),
    ("bot", "JL7sRS"),
    ("webhook", "WjkIKU"),
];

/// How a word of `HAS` or `AUTHOR_TYPES` is written in the language of the interface.
pub(crate) fn written(word: &Word) -> &'static str {
    dc_intl::t(word.1)
}

/// The text of a word as it is sent, minus included, in the language of the interface.
pub(crate) fn written_as(sent: &str, list: &[Word]) -> String {
    let word = sent.strip_prefix('-').unwrap_or(sent);
    let minus = &sent[..sent.len() - word.len()];
    match list.iter().find(|known| known.0 == word) {
        Some(known) => format!("{minus}{}", written(known)),
        None => sent.to_owned(),
    }
}

/// A word in English. Only a forwarded message is sent as something else.
fn english(word: &Word) -> &'static str {
    if word.0 == "snapshot" { "forward" } else { word.0 }
}

/// `x()`: the words `before:`, `during:` and `after:` read as a day or a span.
const RELATIVE: [Word; 5] = [
    ("today", "HYiVEQ"),
    ("yesterday", "cu86KC"),
    ("week", "FvBj/6"),
    ("month", "20uWCw"),
    ("year", "dXC/hn"),
];
const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
const WEEKDAYS: [&str; 7] = [
    "sunday",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
];

/// What an answer stands for (`setData`).
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Answer {
    User(Id),
    Channels(Vec<Id>),
    /// A `has:` or `authorType:` value as it is sent, with its minus.
    Word(String),
    Pinned(bool),
    /// The first day searched, and the first one after them.
    Days(Option<NaiveDate>, Option<NaiveDate>),
    Text(String),
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Kind {
    /// `NON_TOKEN_TYPE`: everything up to the next filter.
    Text,
    Filter(Filter),
    Answer(Filter, Answer),
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Token {
    pub range: Range<usize>,
    pub kind: Kind,
}

/// How much of the end of `text` is `key`, whatever the case.
fn key_at_end(text: &str, key: &str) -> Option<usize> {
    let mut rest = text.chars().rev();
    let mut length = 0;
    for wanted in key.chars().rev() {
        let found = rest.next()?;
        if found != wanted && !found.to_lowercase().eq(wanted.to_lowercase()) {
            return None;
        }
        length += found.len_utf8();
    }
    (length > 0).then_some(length)
}

/// The filter whose key `text` ends with, and the length of the key. The rules are tried from the left, so the longest
/// key wins (`linkFrom` over `from`), and of equal ones the first in the table.
fn filter_at_end(text: &str, names: &dyn Names) -> Option<(Filter, usize)> {
    let mut best: Option<(Filter, usize)> = None;
    for (filter, message, plain) in KEYS {
        for key in [dc_intl::t(message), plain] {
            if let Some(length) = key_at_end(text, key)
                && best.is_none_or(|(_, longest)| length > longest)
                && names.offers(filter)
            {
                best = Some((filter, length));
            }
        }
    }
    best
}

fn skip_space(text: &str) -> usize {
    text.len() - text.trim_start().len()
}

fn digits(text: &str) -> usize {
    text.bytes().take_while(u8::is_ascii_digit).count()
}

/// `D.Ut1`: `^\d{17,19}$`.
fn snowflake(text: &str) -> Option<Id> {
    ((17..=19).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// `ei`: `\d{17,20}`, `@me`, `name#0000` or a username of 2 to 32 characters. The length matched and the value.
fn user_answer(text: &str) -> Option<usize> {
    let n = digits(text);
    if n >= 17 {
        return Some(n.min(20));
    }
    if text
        .get(..3)
        .is_some_and(|head| head.eq_ignore_ascii_case("@me"))
    {
        return Some(3);
    }
    let name = text.bytes().position(|b| matches!(b, b'@' | b'#' | b':'));
    if let Some(name) = name.filter(|name| *name > 0)
        && text[name..].starts_with('#')
        && digits(&text[name + 1..]) >= 4
    {
        return Some(name + 5);
    }
    let word = text
        .bytes()
        .take(32)
        .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.'))
        .count();
    (word >= 2).then_some(word)
}

/// `O`: `#?` then a quoted string (with `\\` and `\"` escapes) or a run of non-space characters.
/// The length matched and the value (without the hash).
fn channel_answer(text: &str) -> Option<(usize, &str)> {
    let hash = usize::from(text.starts_with('#'));
    let body = &text[hash..];
    if body.starts_with('"') {
        let bytes = body.as_bytes();
        let mut at = 1;
        while at < bytes.len() {
            match bytes[at] {
                b'\\' if matches!(bytes.get(at + 1), Some(b'\\' | b'"')) => at += 2,
                b'\\' | b'"' => break,
                _ => at += 1,
            }
        }
        if bytes.get(at) == Some(&b'"') {
            return Some((hash + at + 1, &body[..=at]));
        }
    }
    let run = body.find(char::is_whitespace).unwrap_or(body.len());
    if run > 0 {
        return Some((hash + run, &body[..run]));
    }
    // `#?` gives the hash back when nothing follows it.
    (hash == 1).then_some((1, "#"))
}

/// `W`: a snowflake, or the exact name of channels or threads of the search.
fn channels_of(value: &str, names: &dyn Names) -> Option<Vec<Id>> {
    if let Some(id) = snowflake(value) {
        return Some(vec![id]);
    }
    let name = if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        Cow::Owned(unescape(&value[1..value.len() - 1]))
    } else {
        Cow::Borrowed(value)
    };
    let found = names.channels(&name);
    (!found.is_empty()).then_some(found)
}

/// The name of a channel as it is being typed after `in:`, without its hash and its quotes, the last of which may
/// still be on its way (`en` of module 224467).
pub(crate) fn typed_name(text: &str) -> String {
    let text = text.strip_prefix('#').unwrap_or(text);
    let name = match text.strip_prefix('"') {
        Some(name) => unescape(name.strip_suffix('"').unwrap_or(name)),
        None => text.to_owned(),
    };
    match name.strip_prefix('#') {
        Some(name) => name.to_owned(),
        None => name,
    }
}

/// `replaceAll(/\\(.)/g, ...)`: a backslash and the character after it become that character.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, chars.clone().next()) {
            ('\\', Some(next)) => {
                out.push(next);
                chars.next();
            }
            _ => out.push(c),
        }
    }
    out
}

/// `L` and `y`: one of `list` after an optional `-`, the longest that fits, as it is sent. The regex takes any case and
/// the validator only the exact one.
fn word_answer(text: &str, list: &[Word]) -> Option<(usize, String)> {
    let word = text.strip_prefix('-').unwrap_or(text);
    let minus = &text[..text.len() - word.len()];
    let (known, length) = list
        .iter()
        .flat_map(|known| [(known, written(known)), (known, english(known))])
        .filter(|(_, spelled)| !spelled.is_empty() && word.starts_with(spelled))
        .map(|(known, spelled)| (known, spelled.len()))
        .max_by_key(|(_, length)| *length)?;
    Some((minus.len() + length, format!("{minus}{}", known.0)))
}

/// `k`: `YYYY-M-D`, `YYYY-M`, `YYYY` or a word without digits.
fn date_answer(text: &str) -> Option<usize> {
    if digits(text) >= 4 {
        let rest = &text[4..];
        if let Some(after) = rest.strip_prefix('-') {
            let month = digits(after).min(2);
            if month > 0 {
                let tail = &after[month..];
                if let Some(day_text) = tail.strip_prefix('-') {
                    let day = digits(day_text).min(2);
                    if day > 0 {
                        return Some(4 + 1 + month + 1 + day);
                    }
                }
                return Some(4 + 1 + month);
            }
        }
        return Some(4);
    }
    let word: usize = text
        .chars()
        .take_while(|c| !c.is_ascii_digit() && !c.is_whitespace())
        .map(char::len_utf8)
        .sum();
    (word > 0).then_some(word)
}

/// `j`: the days a relative word, a month, a weekday, a year or a date covers, from the first one to the one after the
/// last.
fn days_of(answer: &str, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
    let day = |start: NaiveDate| Some((start, start + Duration::days(1)));
    let month = |start: NaiveDate| Some((start, start.checked_add_months(Months::new(1))?));
    let year = |year: i32| {
        let start = NaiveDate::from_ymd_opt(year, 1, 1)?;
        Some((start, NaiveDate::from_ymd_opt(year + 1, 1, 1)?))
    };
    let week = today - Duration::days(i64::from(today.weekday().num_days_from_sunday()));
    if !answer.starts_with(|c: char| c.is_ascii_digit()) {
        let answer = answer.to_lowercase();
        let relative = RELATIVE
            .iter()
            .find(|word| answer == word.0 || answer == written(word).to_lowercase());
        if let Some((word, _)) = relative {
            return match *word {
                "today" => day(today),
                "yesterday" => day(today - Duration::days(1)),
                "week" => Some((week, week + Duration::days(7))),
                "month" => month(today.with_day(1)?),
                _ => year(today.year()),
            };
        }
        if let Some(at) = MONTHS.iter().position(|month| *month == answer) {
            return month(NaiveDate::from_ymd_opt(today.year(), at as u32 + 1, 1)?);
        }
        let at = WEEKDAYS.iter().position(|day| *day == answer)?;
        return day(week + Duration::days(at as i64));
    }
    let mut parts = answer.split('-').map(|part| part.parse::<u32>().ok());
    let first = parts.next()?? as i32;
    let Some(second) = parts.next() else {
        // `M()`: the years there were messages in; any other reads as its first day.
        return if (2015..=today.year()).contains(&first) {
            year(first)
        } else {
            day(NaiveDate::from_ymd_opt(first, 1, 1)?)
        };
    };
    day(NaiveDate::from_ymd_opt(first, second?, parts.next().unwrap_or(Some(1))?)?)
}

/// `R`: a run of non-space characters.
fn word_run(text: &str) -> Option<usize> {
    let run = text.find(char::is_whitespace).unwrap_or(text.len());
    (run > 0).then_some(run)
}

/// The answer a filter takes at the start of `rest`, leading space included (every answer rule starts with `\s*`).
fn answer_of(filter: Filter, rest: &str, names: &dyn Names) -> Option<(usize, Answer)> {
    let space = skip_space(rest);
    let text = &rest[space..];
    let (length, answer) = match filter {
        Filter::From | Filter::Mentions => {
            let length = user_answer(text)?;
            let value = &text[..length];
            (length, Answer::User(snowflake(value).or_else(|| names.user(value))?))
        }
        Filter::In => {
            let (length, value) = channel_answer(text)?;
            (length, Answer::Channels(channels_of(value, names)?))
        }
        Filter::Has | Filter::AuthorType => {
            let list: &[Word] = if filter == Filter::Has { &HAS } else { &AUTHOR_TYPES };
            let (length, word) = word_answer(text, list)?;
            (length, Answer::Word(word))
        }
        // `F`
        Filter::Pinned => {
            let word = ["true", "false"].into_iter().find(|word| text.starts_with(word))?;
            (word.len(), Answer::Pinned(word == "true"))
        }
        Filter::Before | Filter::On | Filter::After => {
            let length = date_answer(text)?;
            let (start, end) = days_of(&text[..length], names.today())?;
            let answer = match filter {
                Filter::Before => Answer::Days(None, Some(start)),
                Filter::After => Answer::Days(Some(end), None),
                _ => Answer::Days(Some(start), Some(end)),
            };
            (length, answer)
        }
        Filter::LinkFrom | Filter::FileType | Filter::FileName => {
            let length = word_run(text)?;
            (length, Answer::Text(text[..length].to_owned()))
        }
    };
    Some((space + length, answer))
}

/// Answers the pinned client deletes whole on Backspace and Delete: the rules without `mutable`.
fn answer_mutable(filter: Filter) -> bool {
    !matches!(filter, Filter::Has | Filter::Pinned | Filter::AuthorType)
}

/// The tokens of `text`, which cover all of it. Every filter ends with a colon, so only the colons are looked at.
pub(crate) fn scan(text: &str, names: &dyn Names) -> Vec<Token> {
    let mut out = Vec::new();
    // Where the plain text that is not in a token yet starts, and where a key can.
    let (mut plain, mut at) = (0, 0);
    while let Some(colon) = text[at..].find(':') {
        let end = at + colon + 1;
        let Some((filter, key)) = filter_at_end(&text[at..end - 1], names) else {
            at = end;
            continue;
        };
        let start = end - 1 - key;
        if plain < start {
            out.push(Token {
                range: plain..start,
                kind: Kind::Text,
            });
        }
        out.push(Token {
            range: start..end,
            kind: Kind::Filter(filter),
        });
        at = end;
        // An answer follows only straight behind its filter.
        if let Some((length, answer)) = answer_of(filter, &text[end..], names) {
            at += length;
            out.push(Token {
                range: end..at,
                kind: Kind::Answer(filter, answer),
            });
        }
        plain = at;
    }
    if plain < text.len() {
        out.push(Token {
            range: plain..text.len(),
            kind: Kind::Text,
        });
    }
    out
}

/// The filter and answer stretches of `text`, in order, as the box draws them.
pub(crate) fn tokenize(text: &str, names: &dyn Names) -> Vec<TokenSpan> {
    scan(text, names)
        .into_iter()
        .filter_map(|token| {
            let (filter, mutable) = match token.kind {
                Kind::Text => return None,
                Kind::Filter(_) => (true, false),
                Kind::Answer(filter, _) => (false, answer_mutable(filter)),
            };
            Some(TokenSpan {
                range: token.range,
                filter,
                mutable,
            })
        })
        .collect()
}

/// Takes every answer that has the shape of one.
pub(crate) struct Anything;

impl Names for Anything {
    fn user(&self, _: &str) -> Option<Id> {
        Some(0)
    }
    fn channels(&self, _: &str) -> Vec<Id> {
        vec![0]
    }
}

/// The tokens of a text no one has checked against the known names yet.
pub(crate) fn lenient(text: &str) -> Vec<TokenSpan> {
    tokenize(text, &Anything)
}

/// `N`: a name holding a space, a quote or a backslash goes in quotes with the quote and the backslash escaped.
pub(crate) fn quote(name: &str) -> String {
    if !name.contains([' ', '\\', '"']) {
        return name.to_owned();
    }
    let mut out = String::from("\"");
    for c in name.chars() {
        if matches!(c, '\\' | '"') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// What `Rt` names the current channel as.
pub(crate) enum Scope<'a> {
    /// A server channel (a forum or a voice channel too): `#name`.
    Channel(&'a str),
    /// A thread or a forum post: the name alone.
    Thread(&'a str),
    /// A direct message: the other person's username.
    Dm(&'a str),
    /// A group: its name, or the members' names.
    Group(&'a str),
}

/// The text Ctrl+F puts in the box: `in:` straight against the value, and a space after it (`J` adds one when the
/// query lacks it). The caller replaces the whole box with it.
pub(crate) fn prefill(scope: Scope) -> String {
    let (hash, name) = match scope {
        Scope::Channel(name) => ("#", name),
        Scope::Thread(name) | Scope::Dm(name) | Scope::Group(name) => ("", name),
    };
    format!("{}:{hash}{} ", Filter::In.key(), quote(name))
}

/// `getTextChannelNameDisambiguations`: of channels in order, the second of a name is `name~1`, the third `name~2`.
pub(crate) fn disambiguate<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
    names
        .into_iter()
        .map(|name| match seen.get(name).copied() {
            None => {
                seen.insert(name, 1);
                name.to_owned()
            }
            Some(count) => {
                seen.insert(name, count + 1);
                format!("{name}~{count}")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Known;
    impl Names for Known {
        fn user(&self, value: &str) -> Option<Id> {
            ["@me", "lorean", "My Bot#4821"].iter().position(|name| *name == value).map(|at| at as Id + 1)
        }
        fn channels(&self, name: &str) -> Vec<Id> {
            match name {
                "general" => vec![10, 11],
                "my thread" | "a \"b\"" => vec![12],
                _ => Vec::new(),
            }
        }
        /// A Wednesday.
        fn today(&self) -> NaiveDate {
            NaiveDate::from_ymd_opt(2026, 12, 16).unwrap()
        }
    }

    fn spans(text: &str) -> Vec<(&str, bool)> {
        tokenize(text, &Known)
            .into_iter()
            .map(|span| (&text[span.range], span.filter))
            .collect()
    }

    #[test]
    fn a_filter_and_its_answer_are_two_tokens_and_the_free_text_stays_plain() {
        assert_eq!(
            spans("in:#general hello"),
            vec![("in:", true), ("#general", false)]
        );
        // The answer holds its leading space.
        assert_eq!(
            spans("from: lorean hello"),
            vec![("from:", true), (" lorean", false)]
        );
    }

    #[test]
    fn an_answer_that_names_nothing_leaves_the_filter_alone() {
        assert_eq!(spans("in:#nope hello"), vec![("in:", true)]);
        assert_eq!(spans("from:ghost"), vec![("from:", true)]);
        assert_eq!(spans("has:nothing"), vec![("has:", true)]);
    }

    #[test]
    fn rules_apply_at_every_offset_and_in_any_case() {
        assert_eq!(spans("within:x"), vec![("in:", true)]);
        assert_eq!(spans("IN:general"), vec![("IN:", true), ("general", false)]);
        assert_eq!(
            spans("on:today during:2024-02-29"),
            vec![
                ("on:", true),
                ("today", false),
                ("during:", true),
                ("2024-02-29", false),
            ]
        );
    }

    #[test]
    fn a_colon_belongs_to_the_longest_key_before_it() {
        assert_eq!(
            spans("linkFrom:x from:lorean"),
            vec![("linkFrom:", true), ("x", false), ("from:", true), ("lorean", false)]
        );
        // The answer took the start of the longer key.
        assert_eq!(
            spans("has:linkfrom:lorean"),
            vec![("has:", true), ("link", false), ("from:", true), ("lorean", false)]
        );
        assert_eq!(spans("see http://a.b: 10:30 :"), vec![]);
        assert_eq!(spans("\u{1f389}in:\u{e7}:"), vec![("in:", true)]);
        assert_eq!(spans(""), vec![]);
    }

    #[test]
    fn has_pinned_and_author_type_validate_with_exact_words() {
        assert_eq!(spans("has:image"), vec![("has:", true), ("image", false)]);
        assert_eq!(spans("has:-link"), vec![("has:", true), ("-link", false)]);
        assert_eq!(spans("has:IMAGE"), vec![("has:", true)]);
        assert_eq!(
            spans("pinned:true authorType:bot"),
            vec![
                ("pinned:", true),
                ("true", false),
                ("authorType:", true),
                ("bot", false)
            ]
        );
    }

    #[test]
    fn dates_follow_the_calendar() {
        assert_eq!(
            spans("before:2024-02-30"),
            vec![("before:", true)],
            "30 February is no day"
        );
        assert_eq!(
            spans("after:2024-01"),
            vec![("after:", true), ("2024-01", false)]
        );
        assert_eq!(
            spans("on:WEE\u{212a} on:Friday-13"),
            vec![("on:", true), ("WEE\u{212a}", false), ("on:", true)]
        );
        assert_eq!(
            spans("before:friday"),
            vec![("before:", true), ("friday", false)]
        );
    }

    #[test]
    fn quoted_channel_names_are_one_answer() {
        assert_eq!(
            spans("in:\"my thread\" x"),
            vec![("in:", true), ("\"my thread\"", false)]
        );
        assert_eq!(
            spans("in:#\"a \\\"b\\\"\""),
            vec![("in:", true), ("#\"a \\\"b\\\"\"", false)]
        );
    }

    #[test]
    fn only_the_answers_without_mutable_go_whole() {
        let text = "in:#general has:image";
        let tokens = tokenize(text, &Known);
        let flags: Vec<(bool, bool)> = tokens.iter().map(|t| (t.filter, t.mutable)).collect();
        assert_eq!(
            flags,
            vec![(true, false), (false, true), (true, false), (false, false)]
        );
    }

    #[test]
    fn names_with_spaces_or_quotes_are_quoted_and_escaped() {
        assert_eq!(quote("general"), "general");
        assert_eq!(quote("my thread"), "\"my thread\"");
        assert_eq!(quote("a \"b\" \\"), "\"a \\\"b\\\" \\\\\"");
    }

    #[test]
    fn ctrl_f_names_the_current_place_as_the_official_client_does() {
        assert_eq!(prefill(Scope::Channel("general")), "in:#general ");
        assert_eq!(prefill(Scope::Thread("my thread")), "in:\"my thread\" ");
        assert_eq!(prefill(Scope::Dm("lorean")), "in:lorean ");
        assert_eq!(prefill(Scope::Group("a, b")), "in:\"a, b\" ");
        assert_eq!(prefill(Scope::Channel("my forum")), "in:#\"my forum\" ");
    }

    #[test]
    fn the_prefilled_text_is_a_filter_and_a_known_answer() {
        assert_eq!(
            spans(&prefill(Scope::Channel("general"))),
            vec![("in:", true), ("#general", false)]
        );
        assert_eq!(
            spans(&prefill(Scope::Thread("my thread"))),
            vec![("in:", true), ("\"my thread\"", false)]
        );
    }

    #[test]
    fn same_named_channels_get_a_counter() {
        assert_eq!(
            disambiguate(["general", "chat", "general", "general"]),
            vec!["general", "chat", "general~1", "general~2"]
        );
    }

    fn answers(text: &str) -> Vec<Answer> {
        scan(text, &Known)
            .into_iter()
            .filter_map(|token| match token.kind {
                Kind::Answer(_, answer) => Some(answer),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_tokens_cover_the_text_and_plain_text_runs_to_the_next_filter() {
        let text = "two words from: ghost town in:general bye";
        let tokens = scan(text, &Known);
        let parts: Vec<&str> = tokens.iter().map(|token| &text[token.range.clone()]).collect();
        assert_eq!(parts, ["two words ", "from:", " ghost town ", "in:", "general", " bye"]);
        assert_eq!(tokens[2].kind, Kind::Text);
        assert_eq!(tokens[3].kind, Kind::Filter(Filter::In));
    }

    #[test]
    fn answers_say_what_they_stand_for() {
        assert_eq!(
            answers("from:@me mentions: lorean from:My Bot#4821 from:123456789012345678"),
            [Answer::User(1), Answer::User(2), Answer::User(3), Answer::User(123_456_789_012_345_678)]
        );
        assert_eq!(answers("in:general"), [Answer::Channels(vec![10, 11])]);
        let word = |word: &str| Answer::Word(word.to_owned());
        assert_eq!(answers("has:-forward authorType:bot"), [word("-snapshot"), word("bot")]);
        assert_eq!(answers("pinned:false linkFrom: a.b"), [Answer::Pinned(false), Answer::Text("a.b".into())]);
    }

    #[test]
    fn a_date_word_stands_for_its_days() {
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        for (word, start, end) in [
            ("today", day(2026, 12, 16), day(2026, 12, 17)),
            ("Yesterday", day(2026, 12, 15), day(2026, 12, 16)),
            ("week", day(2026, 12, 13), day(2026, 12, 20)),
            ("month", day(2026, 12, 1), day(2027, 1, 1)),
            ("year", day(2026, 1, 1), day(2027, 1, 1)),
            ("february", day(2026, 2, 1), day(2026, 3, 1)),
            ("friday", day(2026, 12, 18), day(2026, 12, 19)),
            ("2024", day(2024, 1, 1), day(2025, 1, 1)),
            ("2024-05", day(2024, 5, 1), day(2024, 5, 2)),
            ("2024-2-29", day(2024, 2, 29), day(2024, 3, 1)),
        ] {
            assert_eq!(answers(&format!("during: {word}")), [Answer::Days(Some(start), Some(end))], "{word}");
            assert_eq!(answers(&format!("before:{word}")), [Answer::Days(None, Some(start))], "{word}");
            assert_eq!(answers(&format!("after:{word}")), [Answer::Days(Some(end), None)], "{word}");
        }
    }

    #[test]
    fn a_filter_the_search_does_not_have_is_plain_text() {
        struct OneDm;
        impl Names for OneDm {
            fn user(&self, _: &str) -> Option<Id> {
                Some(1)
            }
            fn channels(&self, _: &str) -> Vec<Id> {
                vec![1]
            }
            fn offers(&self, filter: Filter) -> bool {
                filter != Filter::In
            }
        }
        let text = "in:general from:lorean";
        let parts: Vec<Kind> = scan(text, &OneDm).into_iter().map(|token| token.kind).collect();
        assert_eq!(
            parts,
            [Kind::Text, Kind::Filter(Filter::From), Kind::Answer(Filter::From, Answer::User(1))]
        );
    }

    #[test]
    fn a_channel_name_is_read_while_it_is_typed() {
        for (typed, name) in [
            ("gen", "gen"),
            ("#gen", "gen"),
            ("\"my th", "my th"),
            ("\"my thread\"", "my thread"),
            ("#\"a \\\"b\\\"\"", "a \"b\""),
            ("\"", ""),
        ] {
            assert_eq!(typed_name(typed), name);
        }
    }

    #[test]
    fn a_key_in_another_script_ends_at_its_own_letters() {
        assert_eq!(key_at_end("abc \u{4f}\u{308}nce", "\u{f6}nce"), None);
        assert_eq!(key_at_end("abc \u{d6}NCE", "\u{f6}nce"), Some(5));
        assert_eq!(key_at_end("x", "from"), None);
        assert_eq!(key_at_end("x", ""), None);
    }
}
