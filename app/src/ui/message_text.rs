//! Messages of the catalog with bold words and links in them. The words around them come in another order in other
//! languages, so the text is taken whole and what is styled is found by its tag.

use super::*;
use std::ops::Range;

/// The message's paragraphs (its `$p` tags), each as plain text.
pub(super) fn paragraphs(key: &str, values: &dc_intl::Args<'_>) -> Vec<String> {
    dc_intl::paragraph_runs(key, values)
        .into_iter()
        .map(|runs| runs.into_iter().map(|(text, _)| text).collect())
        .collect()
}

/// The texts of the message's runs tagged `tag`, in their order: links drawn as elements of their own.
pub(super) fn tagged_texts(key: &str, tag: &str) -> Vec<String> {
    dc_intl::format_runs(key, &[])
        .into_iter()
        .filter(|(_, run)| run.as_deref() == Some(tag))
        .map(|(text, _)| text)
        .collect()
}

/// A line break inside a message is white space, as it is in a page.
fn unbroken(text: String) -> String {
    if text.contains('\n') {
        text.replace('\n', " ")
    } else {
        text
    }
}

fn semibold() -> gpui::HighlightStyle {
    gpui::HighlightStyle {
        font_weight: Some(FontWeight(600.)),
        ..Default::default()
    }
}

/// The color of a link in a text.
pub(super) fn link_style() -> gpui::HighlightStyle {
    gpui::HighlightStyle {
        color: Some(color("--text-link").into()),
        ..Default::default()
    }
}

/// The message in three parts, the middle one its first run tagged `tag` (`$link`, `$b`, a hook's name), for a run
/// that is an element of its own.
pub(super) fn split_message(
    key: &str,
    values: &dc_intl::Args<'_>,
    tag: &str,
) -> (String, String, String) {
    let mut parts = (String::new(), String::new(), String::new());
    for (part, run) in dc_intl::format_runs(key, values) {
        let part = unbroken(part);
        let tagged = run.as_deref() == Some(tag);
        if !parts.2.is_empty() || (!tagged && !parts.1.is_empty()) {
            parts.2.push_str(&part);
        } else if tagged {
            parts.1.push_str(&part);
        } else {
            parts.0.push_str(&part);
        }
    }
    parts
}

/// Where a run is in the message's text, and its tag.
type TaggedRange = (Range<usize>, Box<str>);

/// The message's text and where its tagged runs are, with the tag of each.
fn tagged_ranges(key: &str, values: &dc_intl::Args<'_>) -> (String, Vec<TaggedRange>) {
    let mut text = String::new();
    let mut ranges = Vec::new();
    for (part, tag) in dc_intl::format_runs(key, values) {
        let part = unbroken(part);
        let start = text.len();
        text.push_str(&part);
        if let Some(tag) = tag.filter(|_| !part.is_empty()) {
            ranges.push((start..text.len(), tag));
        }
    }
    (text, ranges)
}

/// The message as one text, its runs tagged `tag` in `style`.
pub(super) fn styled_message(
    key: &str,
    values: &dc_intl::Args<'_>,
    tag: &str,
    style: gpui::HighlightStyle,
) -> gpui::StyledText {
    let (text, ranges) = tagged_ranges(key, values);
    gpui::StyledText::new(text).with_highlights(
        ranges
            .into_iter()
            .filter(|(_, run)| **run == *tag)
            .map(|(range, _)| (range, style)),
    )
}

/// The message as one text with its `$b` words in semibold.
pub(super) fn bold_message(key: &str, values: &dc_intl::Args<'_>) -> gpui::StyledText {
    styled_message(key, values, "$b", semibold())
}

/// The message as plain text, its line breaks as the spaces a page shows.
pub(super) fn plain_message(key: &str) -> String {
    unbroken(dc_intl::t(key).to_owned())
}

/// The words before and after the run tagged `tag`, for a row whose middle is an element of its own. A row drops a
/// plain space at the end of a text, so the ones beside the element do not break.
pub(super) fn around_message(key: &str, value: &str, tag: &str) -> (String, String) {
    let (before, _, after) = split_message(key, &[(tag, value.into())], tag);
    let before = match before.strip_suffix(' ') {
        Some(words) => format!("{words}\u{a0}"),
        None => before,
    };
    let after = match after.strip_prefix(' ') {
        Some(words) => format!("\u{a0}{words}"),
        None => after,
    };
    (before, after)
}

/// A text of a table in the interface language. Some tables hold a message with its values already in it ("50MB File
/// Uploads") or without its tags; the message takes the values again here.
pub(super) fn filled(text: &'static str) -> gpui::SharedString {
    use dc_intl::{Arg, format, msg, t, tr};
    let speaker = |key: &str| msg!(key, keybind = t("DkSwJ2"));
    let message = match text {
        "100 Emoji Slots" => format("Tlz0x1", &[("numEmojiSlots", Arg::Num(100.))]),
        "50MB File Uploads" => msg!("aFRl53", uploadSizeLimit = "50MB"),
        "100MB File Uploads" => msg!("aFRl53", uploadSizeLimit = "100MB"),
        "500MB File Uploads" => msg!("aFRl53", uploadSizeLimit = "500MB"),
        "Upload up to 30 custom stickers and 150 custom emoji" => {
            msg!("12vFYK", numStickers = 30, numEmojis = 150)
        }
        "Upload up to 60 custom stickers and 250 custom emoji" => {
            msg!("12vFYK", numStickers = 60, numEmojis = 250)
        }
        "Screen share in 1440p/60fps" => msg!("7y2ina", resolution = "1440p", framerate = 60),
        "No limit" => format("r/IcuP", &[("maxUses", Arg::Num(0.))]),
        "Show 18 more sounds" => format("ji1uNt", &[("count", Arg::Num(18.))]),
        "Hide 18 sounds" => format("0JYT98", &[("count", Arg::Num(18.))]),
        "Country/Region: United States" => msg!("e2t1G5", country = t("7LL+Fw")),
        "Adjust the size of the interface. You can also change this with ctrl +/-." => {
            msg!("x9PK/3", modKey = "ctrl")
        }
        "Suppress @everyone and @here" => return plain_message("OWiWAp").into(),
        "Allows members to send sounds from server soundboard. Learn more." => return t("fVE8y8").into(),
        text if text.starts_with("Members with this permission will have every permission and will also bypass") => {
            return t("UJxMrK").into();
        }
        text if text.starts_with("Allows members to be more easily heard in this voice channel.") => {
            speaker("UvB2KP")
        }
        text if text.starts_with("Allows members to be more easily heard in these voice channels.") => {
            speaker("8nIfDP")
        }
        text if text.starts_with("Allows members to be more easily heard in voice channels.") => speaker("j66HgY"),
        text => counted(text).unwrap_or_else(|| tr(text).to_owned()),
    };
    message.into()
}

/// "30 minutes", "8 hours" or "7 Boosts" of a table, whose message counts. A few of them are messages of their own
/// ("24 hours"), which `tr` knows.
fn counted(text: &str) -> Option<String> {
    let (count, noun) = text.split_once(' ')?;
    let (key, name) = match noun {
        "secs" => ("4zv/jq", "secs"),
        "mins" => ("opVZ9q", "mins"),
        "minute" => ("iXLF9W", "minutes"),
        "minutes" => ("Gobn4e", "count"),
        "hours" => ("i5nVyC", "count"),
        "day" | "days" => ("k2UNz+", "days"),
        "Minutes" => ("ICo9Nk", "count"),
        "Hours" => ("LnvrA3", "hours"),
        "Day" => ("jzH70Z", "days"),
        "use" | "uses" => ("r/IcuP", "maxUses"),
        "Soundboard Slots" => ("v+MIfo", "numSoundboardSlots"),
        "Boosts" => ("vbAsA7", "numBoostsRequired"),
        _ => return None,
    };
    if dc_intl::keys_of(text).next().is_some() {
        return None;
    }
    Some(dc_intl::format(key, &[(name, dc_intl::Arg::Num(count.parse().ok()?))]))
}

/// "Level 2", the name of a server's Boost level.
pub(super) fn level_name(tier: u64) -> String {
    match tier {
        1 => dc_intl::tr("Level 1").to_owned(),
        2 => dc_intl::tr("Level 2").to_owned(),
        3 => dc_intl::tr("Level 3").to_owned(),
        _ => format!("Level {tier}"),
    }
}

/// The message as one text whose links are pressed: `press` gets the link's address (the value `values` gives it) or,
/// for a hook, its name.
pub(super) fn linked_message(
    id: impl Into<gpui::ElementId>,
    key: &str,
    values: &dc_intl::Args<'_>,
    press: impl Fn(&str, &mut Window, &mut gpui::App) + 'static,
) -> gpui::InteractiveText {
    let mut text = String::new();
    let mut looks = Vec::new();
    let mut links = Vec::new();
    let mut targets = Vec::new();
    for (part, tag, address) in dc_intl::link_runs(key, values) {
        let part = unbroken(part);
        let start = text.len();
        text.push_str(&part);
        let range = start..text.len();
        match tag.as_deref() {
            None => {}
            Some("$b") => looks.push((range, semibold())),
            Some(tag) => {
                looks.push((range.clone(), link_style()));
                links.push(range);
                targets.push(address.unwrap_or_else(|| tag.to_owned()));
            }
        }
    }
    gpui::InteractiveText::new(id, gpui::StyledText::new(text).with_highlights(looks)).on_click(
        links,
        move |index, window, cx| {
            if let Some(target) = targets.get(index) {
                press(target, window, cx);
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a table holds is the message with its values, word for word.
    #[test]
    fn a_filled_text_is_its_message() {
        for text in [
            "100 Emoji Slots",
            "50MB File Uploads",
            "100MB File Uploads",
            "500MB File Uploads",
            "Upload up to 30 custom stickers and 150 custom emoji",
            "Upload up to 60 custom stickers and 250 custom emoji",
            "Screen share in 1440p/60fps",
            "Show 18 more sounds",
            "Hide 18 sounds",
            "Country/Region: United States",
            "Adjust the size of the interface. You can also change this with ctrl +/-.",
            "Allows members to send sounds from server soundboard. Learn more.",
            "Suppress @everyone and @here",
            "30 minutes",
            "8 hours",
            "24 hours",
            "14 Boosts",
            "24 Soundboard Slots",
            "60 secs",
            "5 mins",
            "1 minute",
            "1 day",
            "7 days",
            "30 Minutes",
            "3 Hours",
            "1 Day",
            "No limit",
            "1 use",
            "100 uses",
            "Settings",
        ] {
            assert_eq!(filled(text), text);
        }
        for section in crate::ui::permission_spec::GUILD {
            for permission in section.permissions {
                let text = filled(permission.description);
                assert!(!text.is_empty() && !text.contains("[object"), "{text}");
            }
        }
    }

    #[test]
    fn a_table_text_with_a_number_counts_in_its_message() {
        assert_eq!(counted("30 minutes").as_deref(), Some("30 minutes"));
        assert_eq!(counted("7 Boosts").as_deref(), Some("7 Boosts"));
        // A message of its own, and words that only look like a count.
        assert_eq!(counted("24 hours"), None);
        assert_eq!(counted("Quiet hours"), None);
        assert_eq!(level_name(2), "Level 2");
    }

    #[test]
    fn the_words_beside_an_element_keep_their_space() {
        assert_eq!(
            around_message("TKDIZg", "#general", "channelHook"),
            ("Posting to\u{a0}".to_owned(), String::new())
        );
        assert_eq!(around_message("GFDmd/", "Ann", "authorHook").0, "Started by\u{a0}");
    }

    #[test]
    fn a_message_splits_around_its_link() {
        assert_eq!(
            split_message("Pv8u2u", &[], "$link"),
            (
                "You haven't completed any Quests yet! ".to_owned(),
                "See all Quests".to_owned(),
                String::new()
            )
        );
        assert_eq!(
            split_message("H/RUY1", &[], "inviteHelpHook").1,
            "Learn more"
        );
    }

    #[test]
    fn tagged_runs_are_found_in_the_text() {
        let (text, ranges) = tagged_ranges("MFwcqO", &[("name", "Night crew".into())]);
        assert_eq!(text, "Welcome to the beginning of the Night crew group.");
        assert_eq!(ranges.len(), 1);
        assert_eq!(&text[ranges[0].0.clone()], "Night crew");
        assert_eq!(&*ranges[0].1, "$b");
    }
}
