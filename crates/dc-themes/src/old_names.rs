//! The names earlier builds of Discord gave the classes this engine reads. A build renames a class by its hash
//! (`chat-2ZfjoI`, `chat__52833`, `chat_f75fb0`, now `chat_z_gUBg`), so a theme written for one names parts that are
//! still there. A name here is read as the class it became; any other stays as it is written, and so does every old name
//! in a theme written for the pinned build, where it is a leftover that styles nothing.

use std::borrow::Cow;

/// The separator and the hash, as long in every form: `-2ZfjoI`, `__52833`, `_f75fb0`, `_z_gUBg`.
const HASH: usize = 7;

/// A class of the pinned build and the hashes it had before, ordered by the name without its hash. `*` stands for any
/// old hash, for names no other part has had. `container`, `wrapper`, `item` and the like name dozens of parts, and
/// `bg` and `side` a second one each, so only the hashes listed count.
const CLASSES: &[(&str, &str)] = &[
    ("accountPopoutButtonWrapper_g6VwXp", "*"),
    ("actionButton_5GqXgh", "-3-B2x- __23182 __2b4bb _e01b91 _f8fa06"),
    ("actionIcon_Wx6SnQ", "-2sw4Sl _b149a2 _c69b6d _d679b5 _f6f816"),
    ("active_xyJHva", "_caf372"),
    ("alt_2i8Bfm", "-1dvXnH __6c563 _c19a55 _ec86aa _f9f2ca"),
    ("app_QbT-Jy", "-2CXKsg __00c92 __160d8 _a01fb1 _de4237"),
    ("app_YRXZu0", "-1BipOi -3xd6d0 _a3002d _b1f720 _bd26cc"),
    ("appMount_gEkNtR", "*"),
    ("autocomplete_rg6La1", "-3jLKbj __0c75a __2e602 __6b0e0 _bea0d0"),
    ("avatar_2i8Bfm", "-2e8lTP __08316 _c19a55 _ec86aa _f9f2ca"),
    ("avatarDecoration_2i8Bfm", "-34OC0G __14b3c __8a0c2 _c19a55 _ec86aa _f9f2ca"),
    ("avatarDecoration_XpIUHy", "-2Wb1Au __44b0c _ae35e3 _c51b4e _cf681a"),
    ("baseLayer_Fd0FEH", "-W6S8cY __13b6b __2b890 __8fda3 __960e4 _d4b6c5"),
    ("bg_Fd0FEH", "-1QIAus __12180 __7adbf __960e4 _d4b6c5"),
    ("button_Y-8oZW", "-12Fmur __4f306 __67645 _adca65 _ae40a4 _f67531"),
    ("button_Z0MHyc", "-3bklZh _d4bf9b _d553e5 _ef319f _f7e168 _f7ecac"),
    ("button_hfM7yP", "-2fCJ0o __24af7 __437ce _cecf00 _f0455c _f9af59"),
    ("buttonWrapper_hfM7yP", "-3YFQGJ __24af7 __69593 _bd4bd7 _cecf00 _f9af59"),
    ("callContainer_hbKzX7", "-HtHELf __1477d _cb9592 _cbde45 _d880dc"),
    ("channel_zln_tS", "-1Shao0 __0aef5 __972a0 _c21703 _c91bad"),
    ("channelTextArea_2x8-Qn", "-1VQBuV __56a36 __648e5 __74017 _bdf0de _d0696b"),
    ("channelTextArea_z_gUBg", "-1FufC0 -1deLlK __2e60f _a7d72e _c2094b _f75fb0"),
    ("chat_z_gUBg", "-2ZfjoI -9g_3Xj __52833 _a7d72e _f75fb0"),
    ("chatContent_z_gUBg", "*"),
    ("clickable_fErCLM", "__81391"),
    ("compact_2i8Bfm", "-2Nkcau __54ecc _c19a55 _ec86aa _eda3c8 _f9f2ca"),
    ("container_86es0b", "-2o3qEW -2vWgD2 _b2ce9c _c8ffbb _cbd271 _f79ab4"),
    ("container_FrbQJp", "-3XgAHv -3s2w-i __01ae2 __694a1 _d1c246 _def45c"),
    ("container_J1Adu_", "-1oeRFJ __4f20e __91a9d _a48b21 _d808b0 _e9f61e"),
    ("container_cbVzxY", "__16eb0"),
    ("container_ejC3ZL", "__5287f _c0c49a _fdeb78"),
    ("container_pfDcF-", "__1ce5d __40430 _a0d621 _b515b3 _e85446"),
    ("container_ybUK7Z", "-ZMc96U __11d72 __26baa __9293f _e44302 _fc4f04"),
    ("container_zrUwGA", "-2cd8Mz __133bf __5c7e7 _bd15da _c2739c"),
    ("containerDefault_Wx6SnQ", "-YUSmu3 __3187b _ae2ea4 _c69b6d _f6f816"),
    ("containerDefault_yOdhm_", "-3TQ5YN __23a29 __29444 _a08117 _e3b32b"),
    ("content_4TfzT5", "-3spvdd __7191e __908e2 _c2654d _d67847 _fc5f50"),
    ("content_oDjP9R", "-3AIQZv -3m6Dij __0e954 _a2f514 _de05de _e40c16"),
    ("content_z_gUBg", "-18rAwf -1jQy2l __01e65 __1a4fe _a7d72e _f75fb0"),
    ("contentWrapper_58b0l2", "-3vHNP2 __08434 __321ed _af5dbb _e0bb2c"),
    ("contents_2i8Bfm", "-2MsGLg _c19a55 _d3ae0d _ec86aa _f41bb2 _f9f2ca"),
    ("cozy_2i8Bfm", "-VmLDNB _c19a55 _ec86aa _f5c119 _f9f2ca"),
    ("divider_4TfzT5", "-2rZFJK __855e3 __908e2 _b9338f _c2654d _fc5f50"),
    ("embedFull_XyW1ZT", "*"),
    ("fixedContent_cR4ic2", "__409aa"),
    ("form_z_gUBg", "-3gdLxP -3qe0Ni __13a2c _a7d72e _d8a4a1 _f75fb0"),
    ("guildSeparator_3WHVfy", "-a4uisj __252b6 __75928 _d0c57e _dcb3cc"),
    ("guilds_pog62O", "-2JjMmN __2b93a __5e434 _a4d4d9 _c48ade"),
    ("header_2i8Bfm", "-2jRmjb __39b23 __6a14d _c19a55 _ec86aa _f9f2ca"),
    ("iconWrapper_ybUK7Z", "-2awDjA __9293f _af9215 _de6cd1 _e44302 _fc4f04"),
    ("interactive_nl_k3a", "-26HRN_ __0786a __776ee _bf202d _f5eb4b _f88cfd"),
    ("interactive_zln_tS", "-iyXY_x __3e804 __972a0 _a868bc _c91bad"),
    ("interactiveSelected_zln_tS", "*"),
    ("isUnread_4TfzT5", "-3Lojb- __6f880 __908e2 _c2654d _de09f5 _fc5f50"),
    ("item_6zZYhF", "-2GWPIy __48dda _aa8da2 _b3f026"),
    ("item__o8_Xq", "-2LIpTv __58105 _c4cd66 _f9d377 _fd07a3"),
    ("item_xyJHva", "_caf372"),
    ("layer_Fd0FEH", "-86YKbF __2efaa __960e4 _d4b6c5 _e552e0 _f7d46a"),
    ("layers_Fd0FEH", "-OrUESM __1c917 __960e4 _a40797 _d4b6c5"),
    ("layers_QbT-Jy", "-1YQhyW __12c9f __160d8 _a01fb1 _a23c37"),
    ("link_TNyK-N", "-1_kTxV __2ea32 __95dc0 _d8bfb3 _ddbb36"),
    ("linkButtonIcon_zln_tS", "*"),
    ("lottieIcon_69Onuk", "__5eb9b __9d8ab _c7076c _f73ef7"),
    ("members_86es0b", "-2y1nVj -3WRCEx __573eb __9f47b _c8ffbb _cbd271"),
    ("membersGroup_86es0b", "*"),
    ("membersWrap_86es0b", "*"),
    ("mentioned_SY_P2T", "-Tre-dv __5126c __58017 _d5deea _fa6fd2"),
    ("menu_M3qk4j", "-1QACrS -2TXYjN __088f7 _c1e9c4 _d90b3d _dc52c6"),
    ("message_SY_P2T", "-2CShn3 __5126c __80c10 _ccca67 _d5deea"),
    ("messageContent_2i8Bfm", "-2t3eCI __21e69 _abea64 _c19a55 _ec86aa _f9f2ca"),
    ("messageListItem_SY_P2T", "*"),
    ("messagesPopoutWrap_6bgemo", "-3zryHW __10dd1 __432f4 __45690 _ac90a2 _b3b384 _e8b59c"),
    ("messagesWrapper_8AE1Qq", "-RpOMA3 __36d07 _add28b _e2e187 _ea2b0b"),
    ("modeSelected_TNyK-N", "*"),
    ("name_TNyK-N", "-28HaxV __2ea32 __4eb92 __8d1ec _d8bfb3"),
    ("name_yOdhm_", "-3BUDLf __27f04 __29444 __590d6 _a08117"),
    ("nowPlayingColumn_zrUwGA", "*"),
    ("page_pog62O", "__5e434 _a4d4d9 _c48ade"),
    ("panels_pog62O", "-3wFtMD __58331 __5e434 _a4d4d9 _c48ade"),
    ("peopleColumn_zrUwGA", "*"),
    ("popover_DpHsW6", "_e986d9 _f84418"),
    ("replyAvatar_2i8Bfm", "-sHd2sU __4ba85 _c19a55 _cea07c _ec86aa _f9f2ca"),
    ("replying_SY_P2T", "-eZ7p5z __38514 __5126c _d5deea _d7b6ad"),
    ("scrollableContainer_2x8-Qn", "-15eg7h __33e06 __74017 _bdf0de _d0696b _ff917f"),
    ("scroller_5dqHTG", "-3X7KbA __3d071 _de945b _ef3116 _fea3ef"),
    ("searchBar_i16Ad0", "-jGtisZ __5a20a __97492 _a46bef _c322aa _e0c60b"),
    ("selected_Wx6SnQ", "-2TbFuo __11b62 __3b4cb _c69b6d _f6f816"),
    ("selected_nl_k3a", "-26oxtA __37292 _bf202d _d94cf9 _f5eb4b _f88cfd"),
    ("side_6zZYhF", "-1lrxIh _aa8da2 _b3f026 _b4b3f6"),
    ("sidebar_cR4ic2", "__409aa"),
    ("sidebar_pog62O", "-1tnWFu __5e434 _a4d4d9 _c48ade _ded4b5 _e031be"),
    ("sidebarList_pog62O", "*"),
    ("spinner_oDjP9R", "_a2f514 _e40c16"),
    ("sprite_SjG8Ug", "-2lxwfc __04eed __294b3 _af14ca _d91a75"),
    ("subtitleContainer_z_gUBg", "_a7d72e _f50402 _f754d4 _f75fb0"),
    ("svg_SZ8p4i", "__2338f _afd438"),
    ("svg_XpIUHy", "-1G_H_8 __44b0c _a6bf1c _c51b4e _f5b652"),
    ("svg_hqZPsU", "-2ifYOU __34dd4 _ad7356 _c5f96a _cc5dd2"),
    ("text_oDjP9R", "-2bYgPB -2oT_0D __32559 __35f5c _a2f514 _e40c16"),
    ("themed_ybUK7Z", "-Hp1KC_ __9293f _b152d4 _e44302 _fc4f04"),
    ("themedBackground_2x8-Qn", "-3uF0xW __3a4c0 __6b1b6 __74017 _bdf0de _d0696b"),
    ("timestamp_2i8Bfm", "-p1Df1m _c19a55 _c79dd2 _cdbd93 _ec86aa _f9f2ca"),
    ("tooltip_3_v8qp", "-33Jwqe __01384 __382e7 __7b090 _b6c360 _c36707"),
    ("typeThread_TNyK-N", "*"),
    ("unread_TNyK-N", "-36eUEm __2ea32 __48cf4 _d8bfb3"),
    ("wrapper_2i8Bfm", "-30-Nkg __09ecc _a62503 _c19a55 _ec86aa _f9f2ca"),
    ("wrapper_TNyK-N", "-NhbLHG __2ea32 __612a5 __7bcde _d8bfb3"),
    ("wrapper_UcGqzv", "__3412a __72c38"),
    ("wrapper_XpIUHy", "-3Un6-K __3ed10 __44b0c _c51b4e _edb6e0"),
];

/// The bytes a class name is made of.
const NAME: [bool; 256] = {
    let mut name = [false; 256];
    let mut byte = 0;
    while byte < 256 {
        name[byte] = (byte as u8).is_ascii_alphanumeric() || byte as u8 == b'_' || byte as u8 == b'-';
        byte += 1;
    }
    name
};

/// How many more names of one kind than of the other settle which build a theme is for.
const LEAD: usize = 64;

/// Whether the theme with these sheets is written in the names of an older build: it has such classes, and no fewer
/// than ones of the pinned build.
pub(crate) fn are_in(sheets: &[&str]) -> bool {
    let (mut old, mut today) = (0usize, 0usize);
    for name in sheets.iter().flat_map(|sheet| sheet.split('.').skip(1)) {
        let end = name.bytes().position(|b| !NAME[usize::from(b)]).unwrap_or(name.len());
        if end <= HASH || !matches!(name.as_bytes()[end - HASH], b'_' | b'-') {
            continue;
        }
        let hash = &name[end - HASH..end];
        // A word such as `-narrow` is no hash.
        if is_word(hash) {
            continue;
        }
        if is_old_hash(hash) {
            old += 1;
        } else {
            today += 1;
        }
        if old.abs_diff(today) == LEAD {
            break;
        }
    }
    old > 0 && old >= today
}

fn is_word(hash: &str) -> bool {
    hash[1..].bytes().all(|b| b.is_ascii_lowercase())
}

/// `selector` with the old names in it, as classes or in quotes in an attribute, replaced by the ones of the pinned
/// build.
pub(crate) fn current(selector: &str) -> Cow<'_, str> {
    let bytes = selector.as_bytes();
    let mut out = String::new();
    let (mut copied, mut start) = (0, 0);
    for end in 0..=bytes.len() {
        if bytes.get(end).is_some_and(|b| NAME[usize::from(*b)]) {
            continue;
        }
        let from = start;
        start = end + 1;
        // The one look at a hash's separator leaves out nearly every name.
        if end - from <= HASH
            || !matches!(bytes[end - HASH], b'_' | b'-')
            || from == 0
            || !matches!(bytes[from - 1], b'.' | b'"' | b'\'' | b'=' | b' ')
        {
            continue;
        }
        if let Some(class) = class_of(&selector[from..end]) {
            out.push_str(&selector[copied..from]);
            out.push_str(class);
            copied = end;
        }
    }
    if copied == 0 {
        return Cow::Borrowed(selector);
    }
    out.push_str(&selector[copied..]);
    Cow::Owned(out)
}

/// The class of the pinned build an old name stands for.
fn class_of(name: &str) -> Option<&'static str> {
    let (stem, hash) = name.split_at(name.len().checked_sub(HASH)?);
    if !is_old_hash(hash) {
        return None;
    }
    let from = CLASSES.partition_point(|(class, _)| stem_of(class) < stem);
    CLASSES[from..]
        .iter()
        .take_while(|(class, _)| stem_of(class) == stem)
        .find(|(_, hashes)| match *hashes {
            "*" => !is_word(hash),
            hashes => hashes.split(' ').any(|old| old == hash),
        })
        .map(|(class, _)| *class)
}

fn stem_of(class: &str) -> &str {
    &class[..class.len() - HASH]
}

fn is_old_hash(hash: &str) -> bool {
    let hex = |hash: &[u8]| hash.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    match hash.as_bytes() {
        [b'-', ..] => true,
        [b'_', b'_', rest @ ..] | [b'_', rest @ ..] => hex(rest),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{CLASSES, HASH, LEAD, are_in, class_of, current, is_old_hash, stem_of};
    use std::borrow::Cow;
    use std::collections::HashSet;

    #[test]
    fn every_old_name_of_a_class_is_read_as_the_class_of_today() {
        for (old, now) in [
            // Renamed three times.
            ("chat-2ZfjoI", "chat_z_gUBg"),
            ("chat__52833", "chat_z_gUBg"),
            ("chat_a7d72e", "chat_z_gUBg"),
            ("chat_f75fb0", "chat_z_gUBg"),
            ("bg__960e4", "bg_Fd0FEH"),
            ("app__160d8", "app_QbT-Jy"),
            ("container_c2739c", "container_zrUwGA"),
            ("container_c8ffbb", "container_86es0b"),
            ("sidebarList_c48ade", "sidebarList_pog62O"),
            // A hash that is not listed, on a name only one part has had.
            ("nowPlayingColumn__01234", "nowPlayingColumn_zrUwGA"),
        ] {
            assert_eq!(current(&format!("#app-mount .{old}:hover")), format!("#app-mount .{now}:hover"));
        }
    }

    #[test]
    fn a_name_without_a_sure_class_stays() {
        for name in [
            "container_a4d4d9",
            "wrapper__01234",
            // A button's own background.
            "bg_67c5da",
            "side-2ur1Qk",
            // It became one of two boxes.
            "container_c11257",
            "membersWrap-narrow",
            "nowPlayingColumn",
            "chat_z_gUBg",
            "item__o8_Xq",
            "theme-dark",
            "-2ZfjoI",
        ] {
            assert_eq!(class_of(name), None, "{name}");
        }
        for selector in [
            "",
            ".",
            "#chat_f75fb0",
            ".chat_f75fb0x",
            ".ü_f75fb0",
            ".theme-dark .bg_Fd0FEH > :is(.a, .b)",
        ] {
            assert!(matches!(current(selector), Cow::Borrowed(s) if s == selector), "{selector}");
        }
    }

    #[test]
    fn old_names_are_read_in_lists_and_attributes() {
        assert_eq!(
            current(":is(.guilds_c48ade, .panels_c48ade):has(> .chat_f75fb0) [class*=\"chat_f75fb0\"], .foo"),
            ":is(.guilds_pog62O, .panels_pog62O):has(> .chat_z_gUBg) [class*=\"chat_z_gUBg\"], .foo"
        );
        assert_eq!(
            current(".container_e44302.themed_e44302::before"),
            ".container_ybUK7Z.themed_ybUK7Z::before"
        );
        assert_eq!(current("[class*=\"chat_\"] [class^='chat-']"), "[class*=\"chat_\"] [class^='chat-']");
    }

    #[test]
    fn a_theme_is_in_old_names_when_most_of_its_classes_are() {
        let old = ".chat_f75fb0 {} .bg__960e4 {} .container-2o3qEW {}";
        let today = ".chat_z_gUBg, .bg_Fd0FEH, .item__o8_Xq, .guilds_pog62O {}";
        assert!(are_in(&[old]));
        assert!(!are_in(&[today]));
        assert!(!are_in(&[old, today]));
        assert!(are_in(&[today, old, old]));
        assert!(!are_in(&["", ".chat, [class*=\"chat_\"] { color: red; }"]));
        // Words, files and values are no classes.
        let words = ".my_button, .bd_switch, .card-narrow { background: url(a_z_gUBg.png); --x: b_z_gUBg; }";
        assert!(are_in(&[words, words, ".chat_f75fb0 {}"]));
        // A clear lead settles it, wherever the rest of the sheets goes.
        assert!(are_in(&[&".chat_f75fb0 {}".repeat(LEAD), &today.repeat(LEAD)]));
    }

    #[test]
    fn the_table_is_ordered_and_names_each_old_class_once() {
        assert!(CLASSES.is_sorted_by_key(|(class, _)| stem_of(class)));
        let mut seen = HashSet::new();
        for (class, hashes) in CLASSES {
            assert!(!is_old_hash(&class[class.len() - HASH..]), "{class}");
            let stem = stem_of(class);
            if *hashes == "*" {
                assert_eq!(CLASSES.iter().filter(|(other, _)| stem_of(other) == stem).count(), 1, "{class}");
                continue;
            }
            for hash in hashes.split(' ') {
                assert!(hash.len() == HASH && is_old_hash(hash), "{class} {hash}");
                assert!(seen.insert((stem, hash)), "{class} {hash}");
            }
        }
    }
}
