//! Which characters have to be shaped together. Text whose letters each get a colour or a place of their own is handed
//! to the text system in parts, and a part is shaped without its neighbours: Arabic letters take the form they have
//! alone, and an emoji of several characters falls into them.

use icu_segmenter::GraphemeClusterSegmenter;

/// Letters that take a form by their neighbours: Arabic, Syriac, N'Ko and Mandaic, their presentation forms, Mongolian,
/// Rohingya and Adlam.
fn joins(c: char) -> bool {
    matches!(c as u32, 0x0600..=0x077F | 0x07C0..=0x07FF | 0x0840..=0x08FF | 0x1800..=0x18AF | 0xFB50..=0xFDFF
        | 0xFE70..=0xFEFC | 0x10D00..=0x10D3F | 0x1E900..=0x1E943)
        && c.is_alphabetic()
}

/// Arabic letters that never join the one after them (`Joining_Type` R and U).
fn ends_a_join(c: char) -> bool {
    matches!(c as u32, 0x0621..=0x0625 | 0x0627 | 0x0629 | 0x062F..=0x0632 | 0x0648 | 0x0671..=0x0677
        | 0x0688..=0x0699 | 0x06C0 | 0x06C3..=0x06CB | 0x06CD | 0x06CF | 0x06D2 | 0x06D3 | 0x06D5 | 0x06EE | 0x06EF)
}

/// Signs that stack the letter after them under the one before (Myanmar, Khmer).
fn stacks(c: char) -> bool {
    matches!(c as u32, 0x1039 | 0x17D2)
}

/// `text` in the smallest parts that look the same when each is shaped alone.
pub(crate) fn parts(text: &str) -> Vec<&str> {
    if text.chars().all(|c| (c as u32) < 0x0300) {
        return text.split_inclusive(|_: char| true).collect();
    }
    let ends: Vec<usize> = GraphemeClusterSegmenter::new().segment_str(text).collect();
    let mut out: Vec<&str> = Vec::with_capacity(ends.len());
    let mut start = 0;
    for ends in ends.windows(3) {
        let [from, at, to] = [ends[0], ends[1], ends[2]];
        let (before, after) = (&text[from..at], &text[at..to]);
        // A letter is the first of its cluster, its marks follow it.
        let letter = before.chars().next().is_some_and(|c| joins(c) && !ends_a_join(c));
        let together = letter && after.chars().next().is_some_and(joins)
            || before.chars().next_back().is_some_and(stacks);
        if !together {
            out.push(&text[start..at]);
            start = at;
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Whether `text` has a script that cannot be set letter by letter from left to right: one written from right to left,
/// or one whose letters join, stack or change places.
pub(crate) fn is_shaped_whole(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c as u32, 0x0590..=0x0DFF | 0x0F00..=0x109F | 0x1780..=0x18AF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFC
            | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_that_join_stay_together_and_others_are_parts_of_their_own() {
        assert_eq!(parts("Ann"), ["A", "n", "n"]);
        assert_eq!(parts("aé中b"), ["a", "é", "中", "b"]);
        assert_eq!(parts("e\u{301}x"), ["e\u{301}", "x"]);
        // Alef, dal and reh do not join what follows; a space parts words.
        assert_eq!(parts("اياد هشام"), ["ا", "يا", "د", " ", "هشا", "م"]);
        assert_eq!(parts("احزان"), ["ا", "حز", "ا", "ن"]);
        // A vowel sign belongs to its letter and does not end the join.
        assert_eq!(parts("مُحَمَّد"), ["مُحَمَّد"]);
        assert_eq!(parts("سلام Ann"), ["سلا", "م", " ", "A", "n", "n"]);
        assert_eq!(parts("👨‍👩‍👧🇹🇷!"), ["👨‍👩‍👧", "🇹🇷", "!"]);
        assert!(parts("").is_empty());
    }

    #[test]
    fn scripts_that_need_their_neighbours_are_shaped_whole() {
        for text in ["اياد", "a שלום", "हिन्दी"] {
            assert!(is_shaped_whole(text), "{text}");
        }
        for text in ["Ann", "Привет", "中文", "ひらがな", "한국어", "ไทย", "𝔊𝔗𝔄 ✨"] {
            assert!(!is_shaped_whole(text), "{text}");
        }
    }
}
