//! Which words of a result are marked: module 697530, which compares words by their stem (module 83956, Porter's
//! second English stemmer), so a search for "running" marks "run" too.
use std::ops::Range;

/// The words that say nothing about a search (`u` of module 697530).
const STOP: [&str; 33] = [
    "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "if", "in", "into", "is", "it",
    "no", "not", "of", "on", "or", "such", "that", "the", "their", "then", "there", "these",
    "they", "this", "to", "was", "will", "with",
];

/// The stretches of letters, digits and underscores. The pinned client knows only those of ASCII (`\W`) and cuts any
/// other word at its accents; here such a word is a whole one.
fn words(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut from = 0;
    std::iter::from_fn(move || {
        let of_word = |c: char| c.is_alphanumeric() || c == '_';
        let start = from + text[from..].find(of_word)?;
        let end = text[start..].find(|c| !of_word(c)).map_or(text.len(), |at| start + at);
        from = end;
        Some(start..end)
    })
}

fn stem_of(word: &str) -> Option<String> {
    let word = word.to_lowercase();
    (!STOP.contains(&word.as_str())).then(|| stem(&word))
}

/// The stems of a query's words (`th`).
pub(in crate::ui) fn stems(query: &str) -> Vec<String> {
    let mut stems: Vec<String> = words(query).filter_map(|word| stem_of(&query[word])).collect();
    stems.sort();
    stems.dedup();
    stems
}

/// The words of `text` with one of the stems (`q$`).
pub(in crate::ui) fn marked(text: &str, stems: &[String]) -> Vec<Range<usize>> {
    if stems.is_empty() {
        return Vec::new();
    }
    words(text)
        .filter(|word| stem_of(&text[word.clone()]).is_some_and(|stem| stems.contains(&stem)))
        .collect()
}

fn vowel(c: char) -> bool {
    matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y')
}

/// Whether the first `end` letters close with a short syllable.
fn short(word: &[char], end: usize) -> bool {
    if end < 2 || !vowel(word[end - 2]) {
        return false;
    }
    let last = word[end - 1];
    match end {
        2 => !vowel(last),
        _ => !vowel(word[end - 3]) && !vowel(last) && !matches!(last, 'w' | 'x' | 'Y'),
    }
}

fn ends(word: &[char], suffix: &str) -> bool {
    let length = suffix.len();
    word.len() >= length && word[word.len() - length..].iter().copied().eq(suffix.chars())
}

/// The first suffix of the list that the word has gives way to its replacement where it lies in the region.
fn replace(word: &mut Vec<char>, region: usize, list: &[(&str, &str)]) {
    if let Some((suffix, other)) = list.iter().find(|(suffix, _)| ends(word, suffix)) {
        let start = word.len() - suffix.len();
        if start >= region {
            word.truncate(start);
            word.extend(other.chars());
        }
    }
}

/// The end of the first consonant after a vowel, from `from` on.
fn region(word: &[char], from: usize) -> usize {
    let at = |from: usize, wanted: bool| {
        word[from..]
            .iter()
            .position(|c| vowel(*c) == wanted)
            .map_or(word.len(), |at| from + at)
    };
    (at(at(from, true), false) + 1).min(word.len())
}

/// The stem of a word in lower case.
fn stem(text: &str) -> String {
    let known = match text {
        "skis" => "ski",
        "skies" => "sky",
        "dying" => "die",
        "lying" => "lie",
        "tying" => "tie",
        "idly" => "idl",
        "gently" => "gentl",
        "ugly" => "ugli",
        "early" => "earli",
        "only" => "onli",
        "singly" => "singl",
        "sky" | "news" | "howe" | "atlas" | "cosmos" | "bias" | "andes" => text,
        _ => "",
    };
    if !known.is_empty() {
        return known.to_owned();
    }
    let mut word: Vec<char> = text.chars().collect();
    if word.len() < 3 {
        return text.to_owned();
    }
    // A `y` that is a consonant is written large.
    for at in 0..word.len() {
        if word[at] == 'y' && (at == 0 || vowel(word[at - 1])) {
            word[at] = 'Y';
        }
    }
    let first = word.iter().position(|c| vowel(*c)).map_or(word.len(), |at| at + 1);
    let starts = |start: &str| word.iter().copied().take(start.len()).eq(start.chars());
    let one = if starts("gener") || starts("arsen") {
        5
    } else if starts("commun") {
        6
    } else {
        region(&word, 0)
    };
    let two = region(&word, one);
    // 1a
    let length = word.len();
    if ends(&word, "sses") {
        word.truncate(length - 2);
    } else if ends(&word, "ies") || ends(&word, "ied") {
        word.truncate(length - if length >= 5 { 2 } else { 1 });
    } else if ends(&word, "s") && !ends(&word, "us") && !ends(&word, "ss") && first < length - 1 {
        word.pop();
    }
    let kept = [
        "inning", "outing", "exceed", "canning", "herring", "earring", "proceed", "succeed",
    ];
    if kept.iter().any(|kept| word.iter().copied().eq(kept.chars())) {
        return word.into_iter().collect();
    }
    // 1b
    let base = word.len() - if ends(&word, "ly") { 2 } else { 0 };
    let head = &word[..base];
    if ends(head, "eed") {
        if base >= one + 3 {
            word.truncate(base - 1);
        }
    } else {
        let cut = [("ed", 2), ("ing", 3)].into_iter().find(|(suffix, _)| ends(head, suffix));
        if let Some((_, cut)) = cut
            && first <= base - cut
        {
            word.truncate(base - cut);
            let end = word.len();
            let double = end >= 2 && word[end - 1] == word[end - 2];
            if ["at", "bl", "iz"].iter().any(|suffix| ends(&word, suffix)) {
                word.push('e');
            } else if double && matches!(word[end - 1], 'b' | 'd' | 'f' | 'g' | 'm' | 'n' | 'p' | 'r' | 't') {
                word.pop();
            } else if one >= end && short(&word, end) {
                word.push('e');
            }
        }
    }
    // 1c
    let length = word.len();
    if length >= 3 && matches!(word[length - 1], 'y' | 'Y') && !vowel(word[length - 2]) {
        word[length - 1] = 'i';
    }
    // 2
    let list = [
        ("ational", "ate"),
        ("ization", "ize"),
        ("fulness", "ful"),
        ("ousness", "ous"),
        ("iveness", "ive"),
        ("tional", "tion"),
        ("biliti", "ble"),
        ("lessli", "less"),
        ("ation", "ate"),
        ("alism", "al"),
        ("aliti", "al"),
        ("iviti", "ive"),
        ("fulli", "ful"),
        ("ousli", "ous"),
        ("entli", "ent"),
        ("enci", "ence"),
        ("anci", "ance"),
        ("abli", "able"),
        ("izer", "ize"),
        ("ator", "ate"),
        ("alli", "al"),
        ("bli", "ble"),
    ];
    if list.iter().any(|(suffix, _)| ends(&word, suffix)) {
        replace(&mut word, one, &list);
    } else if ends(&word, "logi") {
        if word.len() >= one + 3 {
            word.pop();
        }
    } else if ends(&word, "li") && word.len() >= one + 2 && word.len() >= 3 {
        let before = word[word.len() - 3];
        if matches!(before, 'c' | 'd' | 'e' | 'g' | 'h' | 'k' | 'm' | 'n' | 'r' | 't') {
            word.truncate(word.len() - 2);
        }
    }
    // 3
    if ends(&word, "ative") {
        if word.len() >= two + 5 {
            word.truncate(word.len() - 5);
        }
    } else {
        let list = [
            ("ational", "ate"),
            ("tional", "tion"),
            ("alize", "al"),
            ("icate", "ic"),
            ("iciti", "ic"),
            ("ical", "ic"),
            ("ness", ""),
            ("ful", ""),
        ];
        replace(&mut word, one, &list);
    }
    // 4
    if ends(&word, "sion") || ends(&word, "tion") {
        if word.len() >= two + 3 {
            word.truncate(word.len() - 3);
        }
    } else {
        let list = [
            "ement", "ance", "ence", "able", "ible", "ment", "ant", "ent", "ism", "ate", "iti",
            "ous", "ive", "ize", "al", "er", "ic",
        ];
        replace(&mut word, two, &list.map(|suffix| (suffix, "")));
    }
    // 5
    let end = word.len();
    let last_goes = (ends(&word, "ll") && end > two)
        || (ends(&word, "e") && (end > two || !short(&word, end - 1)));
    if end > one && last_goes {
        word.pop();
    }
    word.into_iter().map(|c| if c == 'Y' { 'y' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_are_cut_to_their_stems() {
        for (word, of) in [
            ("running", "run"),
            ("runs", "run"),
            ("hopped", "hop"),
            ("hoping", "hope"),
            ("cats", "cat"),
            ("gas", "gas"),
            ("caresses", "caress"),
            ("ties", "tie"),
            ("cries", "cri"),
            ("cry", "cri"),
            ("say", "say"),
            ("agreed", "agre"),
            ("feed", "feed"),
            ("relational", "relat"),
            ("conditional", "condit"),
            ("usefulness", "use"),
            ("generally", "general"),
            ("communism", "communism"),
            ("happily", "happili"),
            ("friendly", "friend"),
            ("apologies", "apolog"),
            ("replacement", "replac"),
            ("adoption", "adopt"),
            ("rate", "rate"),
            ("controlling", "control"),
            ("succeeds", "succeed"),
            ("skies", "sky"),
            ("youth", "youth"),
            ("ab", "ab"),
        ] {
            assert_eq!(stem(word), of, "{word}");
        }
    }

    fn shown<'a>(text: &'a str, query: &str) -> Vec<&'a str> {
        marked(text, &stems(query)).into_iter().map(|range| &text[range]).collect()
    }

    #[test]
    fn whole_words_of_the_same_stem_are_marked() {
        assert_eq!(shown("He RUNS, she's running; a runner overrun", "run"), ["RUNS", "running"]);
        assert_eq!(shown("the cat and the hat", "the hat"), ["hat"]);
        assert!(shown("concatenate", "cat").is_empty());
        assert!(shown("anything", "").is_empty());
        assert_eq!(shown("\u{130}zmir, \u{e7}a\u{11f}r\u{131}! \u{c7}a\u{11f}r\u{131}lar", "\u{e7}a\u{11f}r\u{131}"), ["\u{e7}a\u{11f}r\u{131}"]);
    }
}
