//! Formatter tests against real messages of the pinned build's catalogs. The foreign catalogs are read from
//! `design/snapshot/dumps/STRINGS/` (local only, `tools/dump-strings.mjs`); en-US is the compiled-in one.

use super::*;
use crate::own_texts::{LANGUAGES, Language};
use std::path::PathBuf;

fn dump(locale: &str) -> Option<String> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../design/snapshot/dumps/STRINGS")
        .join(format!("{locale}.json"));
    match std::fs::read_to_string(&path) {
        Ok(json) => Some(json),
        Err(_) => {
            eprintln!("{} is missing: run tools/dump-strings.mjs", path.display());
            None
        }
    }
}

fn catalog(locale: &str) -> Option<&'static Catalog> {
    static CACHE: OnceLock<std::sync::Mutex<HashMap<String, &'static Catalog>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some(found) = cache.get(locale) {
        return Some(found);
    }
    let parsed: &'static Catalog =
        Box::leak(Box::new(Catalog::parse(locale, &[&dump(locale)?]).unwrap()));
    cache.insert(locale.to_owned(), parsed);
    Some(parsed)
}

/// A locale's catalogs of every loader, read from the pinned build's chunk files in `design/snapshot/assets/`.
fn every_catalog(locale: &str) -> Option<&'static Catalog> {
    let assets = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../design/snapshot/assets");
    let mut jsons = Vec::new();
    for file in chunk_files(locale) {
        let Ok(source) = std::fs::read_to_string(assets.join(file)) else {
            eprintln!("{file} is missing from design/snapshot/assets");
            return None;
        };
        jsons.push(catalog_json(&source).unwrap_or_else(|| panic!("{file} holds a catalog")));
    }
    let jsons: Vec<&str> = jsons.iter().map(String::as_str).collect();
    Some(Box::leak(Box::new(Catalog::parse(locale, &jsons).unwrap())))
}

fn plain_in(locale: &str, key: &str, values: &Args<'_>) -> Option<String> {
    let catalog = if locale == DEFAULT_LOCALE {
        en_us()
    } else {
        catalog(locale)?
    };
    let message = catalog
        .get(key)
        .unwrap_or_else(|| panic!("{locale} has {key}"));
    Some(format::plain(
        &message.nodes,
        values,
        locale_data::formatters(locale),
    ))
}

/// "Added {name}. {count, plural, =0 {...} one {# recipient selected} other {...}}." (`u2qHzE`).
fn recipients(locale: &str, count: f64) -> Option<String> {
    plain_in(
        locale,
        "u2qHzE",
        &[("name", Arg::from("Ann")), ("count", Arg::Num(count))],
    )
}

#[test]
fn english_plural_exact_and_categories() {
    assert_eq!(
        recipients("en-US", 0.0).unwrap(),
        "Added Ann. No recipients selected."
    );
    assert_eq!(
        recipients("en-US", 1.0).unwrap(),
        "Added Ann. 1 recipient selected."
    );
    assert_eq!(
        recipients("en-US", 1234.0).unwrap(),
        "Added Ann. 1,234 recipients selected."
    );
}

#[test]
fn russian_plural_one_few_many_other() {
    let Some(_) = catalog("ru") else { return };
    let at = |count| recipients("ru", count).unwrap();
    assert_eq!(at(0.0), "Пользователь Ann добавлен. Получатели не выбраны.");
    assert_eq!(
        at(1.0),
        "Пользователь Ann добавлен. Выбран 1\u{a0}получатель."
    );
    assert_eq!(
        at(21.0),
        "Пользователь Ann добавлен. Выбран 21\u{a0}получатель."
    );
    assert_eq!(
        at(3.0),
        "Пользователь Ann добавлен. Выбрано 3\u{a0}получателя."
    );
    assert_eq!(
        at(5.0),
        "Пользователь Ann добавлен. Выбрано 5\u{a0}получателей."
    );
    assert_eq!(
        at(11.0),
        "Пользователь Ann добавлен. Выбрано 11\u{a0}получателей."
    );
    // A fraction is `other` in Russian; `#` is the locale's number, grouped with a no-break space.
    assert_eq!(
        at(1.5),
        "Пользователь Ann добавлен. Выбрано 1,5\u{a0}получателей."
    );
    assert_eq!(
        at(1000.0),
        "Пользователь Ann добавлен. Выбрано 1\u{a0}000\u{a0}получателей."
    );
}

#[test]
fn polish_plural_few_and_many() {
    let Some(_) = catalog("pl") else { return };
    let at = |count| recipients("pl", count).unwrap();
    assert_eq!(at(1.0), "Dodano Ann. 1 odbiorca wybrany.");
    assert_eq!(at(22.0), "Dodano Ann. 22 odbiorcy wybrani.");
    assert_eq!(at(12.0), "Dodano Ann. 12 odbiorców wybranych.");
    assert_eq!(at(25.0), "Dodano Ann. 25 odbiorców wybranych.");
    // Polish groups from five digits on (CLDR minimumGroupingDigits 2).
    assert_eq!(at(1000.0), "Dodano Ann. 1000 odbiorców wybranych.");
}

#[test]
fn czech_few_and_numbers_inside_options() {
    let Some(_) = catalog("cs") else { return };
    assert_eq!(
        recipients("cs", 4.0).unwrap(),
        "Přidaný příjemce: Ann. 4\u{a0}vybraní příjemci."
    );
    // Turkish and Japanese write the count with a Number node inside `other`.
    if catalog("tr").is_some() {
        assert_eq!(
            recipients("tr", 1000.0).unwrap(),
            "Ann eklendi. 1.000 alıcı seçildi."
        );
    }
    if catalog("ja").is_some() {
        assert_eq!(
            recipients("ja", 1000.0).unwrap(),
            "Annを追加しました。1,000人の受信者が選択されました。"
        );
    }
}

#[test]
fn select_with_booleans_and_strings() {
    // "Noise cancellation is {enabled, select, ...} by the {inputProfile, select, ...} input profile." (`/tqmfM`).
    let values = [
        ("enabled", Arg::from(false)),
        ("inputProfile", Arg::from("STUDIO")),
    ];
    assert_eq!(
        plain_in("en-US", "/tqmfM", &values).unwrap(),
        "Noise cancellation is disabled by the Studio input profile."
    );
    let other = [
        ("enabled", Arg::from("maybe")),
        ("inputProfile", Arg::from("NONE")),
    ];
    assert_eq!(
        plain_in("en-US", "/tqmfM", &other).unwrap(),
        "Noise cancellation is controlled by the selected input profile."
    );
    // "Monthly on the {nth, select, 1 {first} ...} {weekday}" with a number for the select (`mjOEBk`).
    if catalog("ru").is_some() {
        let values = [("nth", Arg::Num(2.0)), ("weekday", Arg::from("вторник"))];
        assert_eq!(
            plain_in("ru", "mjOEBk", &values).unwrap(),
            "Ежемесячно (каждый второй день: вторник)"
        );
    }
}

#[test]
fn tags_inside_plural_options_keep_the_pound() {
    // "{emojiName} Super reacted by {a} and {n, plural, one {$link[1 other]} other {$link[# others]}}" (`G98B0W`).
    let values = [
        ("emojiName", Arg::from(":fire:")),
        ("a", Arg::from("Ann")),
        ("n", Arg::Num(3.0)),
        ("onClick", Arg::from("")),
    ];
    assert_eq!(
        plain_in("en-US", "G98B0W", &values).unwrap(),
        ":fire: Super reacted by Ann and 3 others"
    );
    if catalog("pl").is_some() {
        let mut one = values.clone();
        one[2].1 = Arg::Num(1.0);
        assert_eq!(
            plain_in("pl", "G98B0W", &one).unwrap(),
            "Użytkownik Ann i 1 inny użyli superreakcji z emoji :fire:"
        );
    }
}

#[test]
fn reserialize_writes_icu_source_and_markdown() {
    let nodes = &en_us().get("u2qHzE").unwrap().nodes;
    assert_eq!(
        format::reserialize(nodes),
        "Added {name}. {count, plural, =0 {No recipients selected} one {# recipient selected} other {# recipients selected}}."
    );
    let nodes = &en_us().get("G98B0W").unwrap().nodes;
    assert!(
        format::reserialize(nodes)
            .ends_with("one {[1 other]({onClick})} other {[# others]({onClick})}}")
    );
}

#[test]
fn locale_names_are_under_the_hash_of_their_code() {
    // `runtimeHashMessageKey("tr")`: module 226536 reads "Turkish" / "Türkçe" there.
    assert_eq!(message_key("tr"), "N4rhgZ");
    assert!(en_us_text(&message_key("ja")).is_some());
    for code in locales().filter(|code| *code != "id") {
        assert!(
            en_us_text(&message_key(code)).is_some(),
            "{code} has a localized name"
        );
    }
}

#[test]
fn the_reverse_table_is_the_literal_en_us_messages() {
    // Regenerate with tools/gen-intl.py when this fails.
    let mut literal = 0;
    let official = Catalog::from_static(DEFAULT_LOCALE, vec![EN_US_JSON]).unwrap();
    official.each_message(|key, message| {
        if let Some(text) = ast::literal(&message.nodes).filter(|text| !text.is_empty()) {
            literal += 1;
            assert!(keys_of(&text).any(|known| known == key), "{key} {text:?}");
        }
    });
    assert_eq!(literal, reverse::REVERSE.len());
    assert!(
        reverse::REVERSE
            .windows(2)
            .all(|pair| pair[0].0 <= pair[1].0)
    );
}

#[test]
fn newer_build_messages_fall_back_to_english_in_other_locales() {
    // `en-US.newer.json` is merged into en-US only; a Dutch catalog has none of its keys, and there are no own Dutch
    // messages.
    let newer: serde_json::Value =
        serde_json::from_str(include_str!("../data/en-US.newer.json")).unwrap();
    let keys: Vec<&String> = newer["messages"].as_object().unwrap().keys().collect();
    assert!(!keys.is_empty());
    let dutch: &'static Catalog = Box::leak(Box::new(
        Catalog::parse("nl", &[r#"{"xNiB/O":["Aanbevolen"]}"#]).unwrap(),
    ));
    let (locale, found) = message_in("nl", Some(dutch), "xNiB/O").unwrap();
    assert_eq!(locale, "nl");
    assert_eq!(found.text.as_deref(), Some("Aanbevolen"));
    for key in keys {
        let (locale, found) =
            message_in("nl", Some(dutch), key).unwrap_or_else(|| panic!("{key} resolves"));
        assert_eq!(locale, DEFAULT_LOCALE, "{key}");
        assert!(std::ptr::eq(found, en_us().get(key).unwrap()), "{key}");
    }
    let (_, daily) = message_in("nl", Some(dutch), "a05zGh").unwrap();
    assert_eq!(daily.text.as_deref(), Some("Daily deals"));
    // The pinned Dutch catalogs, when present, lack them too.
    if let Some(pinned) = every_catalog("nl") {
        assert!(pinned.get("a05zGh").is_none());
        assert_eq!(
            message_in("nl", Some(pinned), "a05zGh").unwrap().0,
            DEFAULT_LOCALE
        );
    }
}

#[test]
fn a_message_that_counts_has_a_form_for_each_choice() {
    let mut forms = Vec::new();
    each_form(&mut |key, text| {
        if key == "XRkuof" {
            forms.push(text.replace(TEMPLATE_HOLE, "#"));
        }
        assert!(key != "laViwx", "a plain message has no forms");
    });
    assert_eq!(forms, ["# vote", "# votes"]);
}

#[test]
fn a_key_without_a_translation_does_not_count_for_english() {
    let some = Catalog::parse("tr", &[r#"{"laViwx":["Pano"]}"#]).unwrap();
    let some: &'static Catalog = Box::leak(Box::new(some));
    assert!(keys_of("Board").count() > 2);
    assert_eq!(resolve("Board", "tr", Some(some)), Resolved::One("Pano"));
    assert_eq!(resolve("Friends", "tr", Some(some)), Resolved::One("Friends"));
}

#[test]
fn ambiguous_literals_resolve_by_their_translations() {
    assert_eq!(resolve("No such literal anywhere", "tr", None), Resolved::Unknown);
    assert_eq!(resolve("Friends", "tr", None), Resolved::One("Friends"));
    let Some(turkish) = every_catalog("tr") else {
        return;
    };
    // "Friends" is four keys of three catalogs that Turkish translates alike.
    assert_eq!(keys_of("Friends").count(), 4);
    assert_eq!(
        resolve("Friends", "tr", Some(turkish)),
        Resolved::One("Arkadaşlar")
    );
    // "Preview" is several keys; Turkish has "Önizleme" for most and "Ön İzleme" for some.
    assert!(keys_of("Preview").count() >= 15);
    assert_eq!(
        resolve("Preview", "tr", Some(turkish)),
        Resolved::Ambiguous("Önizleme")
    );
}

#[test]
fn system_languages_match_like_module_226536() {
    let available = [
        "en-US", "en-GB", "zh-CN", "zh-TW", "es-ES", "es-419", "no", "pt-BR", "de",
    ];
    assert_eq!(match_locale("de-AT", &available, "en-US"), "de");
    assert_eq!(match_locale("es", &available, "en-US"), "es-ES");
    assert_eq!(match_locale("nb", &available, "en-US"), "no");
    assert_eq!(match_locale("zh-Hant-HK", &available, "en-US"), "zh-TW");
    assert_eq!(match_locale("zh-HK", &available, "en-US"), "zh-CN");
    assert_eq!(match_locale("pt-PT", &available, "en-US"), "pt-BR");
    assert_eq!(match_locale("en-AU", &available, "en-US"), "en-US");
    assert_eq!(match_locale("xx", &available, "en-US"), "en-US");
}

#[test]
fn the_chunk_of_a_locale_holds_its_dumped_catalog() {
    let file = chunk_files("tr").next().unwrap();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../design/snapshot/assets")
        .join(file);
    let (Ok(source), Some(dumped)) = (std::fs::read_to_string(&path), dump("tr")) else {
        return;
    };
    let json = catalog_json(&source).unwrap();
    let read: serde_json::Value = serde_json::from_str(&json).unwrap();
    let dumped: serde_json::Value = serde_json::from_str(&dumped).unwrap();
    assert_eq!(read, dumped);
}

/// Held by the test that moves the global locale and by those that read it, so none sees another's language.
fn the_locale() -> std::sync::MutexGuard<'static, ()> {
    static LOCALE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCALE.lock().unwrap_or_else(|held| held.into_inner())
}

/// The one test that moves the global locale.
#[test]
fn the_current_locale_switches_and_falls_back() {
    let _locale = the_locale();
    assert_eq!(locale(), "en-US");
    assert_eq!(t("cduTBL"), "User Settings");
    assert_eq!(tr("User Settings"), "User Settings");
    // A key no catalog has reads as nothing, whichever way it is looked up.
    assert_eq!(t("no-such-key"), "");
    assert_eq!(format("no-such-key", &[]), "");
    assert_eq!(string("no-such-key"), "");
    assert!(format_runs("no-such-key", &[]).is_empty());
    assert!(paragraph_runs("no-such-key", &[]).is_empty());
    assert!(!has_key("no-such-key"));
    assert_eq!(en_us_text("no-such-key"), None);
    // A switch to a locale with a small catalog of its own: its messages, then en-US for what it lacks or holds in
    // another shape, then en-US again after switching back.
    let japanese = message_key("ja");
    let japanese_in_english = en_us_text(&japanese).unwrap();
    let before = generation();
    assert!(set_locale("fr"));
    assert_eq!(locale(), "fr");
    assert!(generation() > before);
    assert_eq!(t("cduTBL"), "User Settings", "not installed yet");
    let french = format!(
        r#"{{"cduTBL": ["Paramètres utilisateur"], "u2qHzE": ["Ajouté ", [1, "name"], "."], "{japanese}": 5}}"#
    );
    install("fr", &[&french]).unwrap();
    assert!(is_loaded("fr"));
    assert_eq!(t("cduTBL"), "Paramètres utilisateur");
    assert_eq!(t!("u2qHzE", name = "Ann"), "Ajouté Ann.");
    assert_eq!(t(&japanese), japanese_in_english);
    assert_eq!(t_in("fr", &japanese), None);
    assert_eq!(t_in("fr", "cduTBL"), Some("Paramètres utilisateur"));
    assert_eq!(t("no-such-key"), "");
    judge_lookups();
    assert!(set_locale("en-US"));
    judge_lookups();
    assert_eq!(t("cduTBL"), "User Settings");
    assert!(set_locale("fr"));
    assert_eq!(t("cduTBL"), "Paramètres utilisateur", "kept after a switch");
    judge_lookups();
    a_text_in_parts_reads_in_the_language_s_own_order();
    assert!(set_locale("en-US"));
    let Some(json) = dump("de") else { return };
    let before = generation();
    assert!(set_locale("de"));
    assert!(generation() > before);
    // Not installed yet: en-US shows, as the official loader's fallback does while the chunk loads.
    assert_eq!(tr("User Settings"), "User Settings");
    install("de", &[&json]).unwrap();
    assert_eq!(tr("User Settings"), "Benutzereinstellungen");
    assert_eq!(t("cduTBL"), "Benutzereinstellungen");
    assert_eq!(
        t!("u2qHzE", name = "Ann", count = 2),
        "Ann hinzugefügt. 2 Empfänger ausgewählt."
    );
    judge_lookups();
    assert_eq!(number(1234.5), "1.234,5");
    assert_eq!(localized_locale_name("de"), "Deutsch");
    // A key neither the locale nor its own messages have comes from en-US.
    let mut missing = None;
    en_us().each_message(|key, message| {
        if missing.is_none()
            && let Some(text) = &message.text
            && catalog("de").unwrap().get(key).is_none()
            && own("de").unwrap().get(key).is_none()
        {
            missing = Some((key.to_owned(), text.clone()));
        }
    });
    let missing = missing.unwrap();
    assert_eq!(t(&missing.0), &*missing.1);
    assert!(!set_locale("de"));
    assert!(set_locale("xx-unknown"));
    assert_eq!(locale(), "en-US");
    assert_eq!(tr("User Settings"), "User Settings");
}

/// Turkish names the second link of `W0/7DD` first: the words come from its message, and each link keeps its place
/// among the English ones, which is what a view's click handler counts by.
fn a_text_in_parts_reads_in_the_language_s_own_order() {
    use crate::parts::{Style, linked};
    let turkish = r#"{"W0/7DD": ["Yaş grubun henüz doğrulanmadı, bu yüzden yetişkin olduğunu ", [8, "$link", ["doğrulayana"], [[1, "handleOnConfirmAgeHook"]]], " kadar yetişkinlere yönelik ", [8, "$link", ["bazı içerikler ve ayarlar"], [[1, "handleOnAgeGatedContentHook"]]], " kullanılamaz."], "8O0mlf": "Daha fazla bilgi"}"#;
    install("tr", &[turkish]).unwrap();
    assert!(set_locale("tr"));
    let parts = [
        ("Your age group hasn\u{2019}t been confirmed yet, so ", Style::Plain),
        ("some content and settings", Style::Link),
        (" meant for adults aren\u{2019}t available until you ", Style::Plain),
        ("confirm you\u{2019}re an adult", Style::Link),
        (".", Style::Plain),
    ];
    let drawn = linked(&parts);
    let links: Vec<(&str, usize)> = drawn
        .iter()
        .filter(|(_, style, _)| *style == Style::Link)
        .map(|(text, _, place)| (text.as_str(), *place))
        .collect();
    assert_eq!(links, [("do\u{11f}rulayana", 1), ("baz\u{131} i\u{e7}erikler ve ayarlar", 0)]);
    assert!(drawn[0].0.starts_with("Ya\u{15f} grubun hen\u{fc}z"), "{drawn:?}");
    // A text no message holds stays as it is written.
    let own = [("Written by hand, ", Style::Plain), ("here", Style::Link)];
    assert_eq!(linked(&own)[1], ("here".to_owned(), Style::Link, 0));
}

/// `msg!` takes whatever prints; a number is grouped by the message's own number node.
#[test]
fn a_message_takes_any_value_that_prints() {
    let _locale = the_locale();
    let name = String::from("Ann");
    assert_eq!(msg!("u2qHzE", name = name, count = 2), "Added Ann. 2 recipients selected.");
    assert_eq!(msg!("MugpMu", numSessions = 1234_u32), "1,234 sessions");
}

/// Each run of a `$link` tag comes with the value its control part names, whatever the order.
#[test]
fn link_runs_carry_their_address() {
    let _locale = the_locale();
    let runs = link_runs("U6vLcA", &[("openPremiumSettings", "https://a.example".into())]);
    let links: Vec<_> = runs.iter().filter(|(_, tag, _)| tag.as_deref() == Some("$link")).collect();
    assert_eq!(links.len(), 1, "{runs:?}");
    assert_eq!(links[0].2.as_deref(), Some("https://a.example"), "{runs:?}");
}

/// [`t`] and [`tr`] in the current locale against a lookup in the catalogs each time: known names, cut and lengthened
/// ones, over and over in a random order, so names of one slot take turns.
fn judge_lookups() {
    let (locale, catalog) = current();
    let looked_up = |key: &str| match message_in(locale, catalog, key) {
        Some((_, Message { text: Some(text), .. })) => text.to_string(),
        Some((locale, message)) => format::plain(&message.nodes, &[], locale_data::formatters(locale)),
        None => String::new(),
    };
    let translated = |text: &str| match resolve(text, locale, catalog) {
        _ if locale == DEFAULT_LOCALE => text.to_owned(),
        Resolved::Unknown => text.to_owned(),
        Resolved::One(found) | Resolved::Ambiguous(found) => found.to_owned(),
    };
    let mut seed: u64 = std::env::var("INTL_SEED").ok().and_then(|seed| seed.parse().ok()).unwrap_or(5);
    let mut random = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below as u64) as usize
    };
    let mut recent = Vec::new();
    for _ in 0..20_000 {
        let (text, key) = if recent.len() > 300 && random(2) == 0 {
            recent[recent.len() - 1 - random(300)]
        } else {
            reverse::REVERSE[random(reverse::REVERSE.len())]
        };
        recent.push((text, key));
        for name in [text, key] {
            let cut = &name[..name.floor_char_boundary(random(name.len() + 1))];
            for name in [name.to_owned(), cut.to_owned(), format!("{name} ")] {
                assert_eq!(t(&name), looked_up(&name), "{name:?} in {locale}");
                assert_eq!(tr(&name), translated(&name), "{name:?} in {locale}");
            }
        }
    }
}

#[test]
fn numbers_follow_the_locale_like_intl_number_format() {
    let at = |locale: &str, value| locale_data::formatters(locale).number(value, None);
    assert_eq!(at("en-US", 1234567.891), "1,234,567.891");
    assert_eq!(at("en-US", 0.12345), "0.123");
    assert_eq!(at("en-US", 2.5), "2.5");
    assert_eq!(at("de", 1234.5), "1.234,5");
    assert_eq!(at("fr", 1234.5), "1\u{202f}234,5");
    assert_eq!(at("no", 1234.5), "1\u{a0}234,5");
    assert_eq!(at("hi", 1234567.0), "12,34,567");
    assert_eq!(at("es-ES", 1234.0), "1234");
    assert_eq!(at("es-ES", 12345.0), "12.345");
    assert_eq!(at("ja", 1234.0), "1,234");
    // Plural categories of locales the catalogs use beyond one/other.
    let category =
        |locale: &str, value| locale_data::formatters(locale).plural_category(value, false);
    assert_eq!(category("lt", 2.0), "few");
    assert_eq!(category("lt", 0.5), "many");
    assert_eq!(category("uk", 11.0), "many");
    assert_eq!(category("hr", 23.0), "few");
    assert_eq!(category("ja", 1.0), "other");
    assert_eq!(category("fr", 0.0), "one");
}

/// "{count}+ new messages since {timestamp, time, short} on {timestamp, date, long}" (`tHqbtg`): one value, its time
/// in the Time node and its date in the Date node.
#[test]
fn a_moment_prints_its_time_and_its_date_where_the_message_asks() {
    let _locale = the_locale();
    let when = Arg::When {
        date: "November 8, 2026".into(),
        time: "7:36 AM".into(),
    };
    let text = format("tHqbtg", &[("count", Arg::Num(50.0)), ("timestamp", when)]);
    assert_eq!(text, "50+ new messages since 7:36 AM on November 8, 2026");
}

/// "**{a}** and **{b}** are typing..." (`rB0CUa`): the names in bold runs, the rest plain.
#[test]
fn runs_keep_the_bold_names_apart() {
    let _locale = the_locale();
    let runs = format_runs("rB0CUa", &[("a", Arg::from("Ann")), ("b", Arg::from("Bo"))]);
    let shown: Vec<(&str, Option<&str>)> = runs
        .iter()
        .map(|(text, tag)| (text.as_str(), tag.as_deref()))
        .collect();
    assert_eq!(
        shown,
        [
            ("Ann", Some("$b")),
            (" and ", None),
            ("Bo", Some("$b")),
            (" are typing...", None)
        ]
    );
}

/// "{emojiName} reacted by {a} and <$link>{n, plural, one {1 other} other {# others}}</$link>" (`dgtYDJ`): the link
/// inside the plural keeps its run, and `#` prints the count.
#[test]
fn runs_keep_a_tag_inside_a_plural_option() {
    let _locale = the_locale();
    let shown = |n: f64| -> Vec<(String, Option<String>)> {
        format_runs(
            "dgtYDJ",
            &[
                ("emojiName", Arg::from(":joy:")),
                ("a", Arg::from("Ann")),
                ("n", Arg::Num(n)),
            ],
        )
        .into_iter()
        .map(|(text, tag)| (text, tag.map(String::from)))
        .collect()
    };
    let link = |text: &str| (text.to_owned(), Some("$link".to_owned()));
    let plain = |text: &str| (text.to_owned(), None);
    assert_eq!(
        shown(1.),
        [plain(":joy: reacted by Ann and "), link("1 other")]
    );
    assert_eq!(
        shown(12.),
        [plain(":joy: reacted by Ann and "), link("12 others")]
    );
}

/// moment's `humanize()`: its rounding and thresholds, and the words of the moment locales (functions included).
#[test]
fn durations_humanize_in_the_moment_locales() {
    let minute = 60_000;
    let hour = 60 * minute;
    let day = 24 * hour;
    assert_eq!(humanize_in("en-US", 10_000, false), "a few seconds");
    assert_eq!(humanize_in("en-US", 60_000, false), "a minute");
    assert_eq!(humanize_in("en-US", 89_000, false), "a minute");
    assert_eq!(humanize_in("en-US", 120_000, false), "2 minutes");
    assert_eq!(humanize_in("en-US", 44 * minute, false), "44 minutes");
    assert_eq!(humanize_in("en-US", 45 * minute, false), "an hour");
    assert_eq!(humanize_in("en-US", 3 * hour, false), "3 hours");
    assert_eq!(humanize_in("en-US", 30 * hour, false), "a day");
    assert_eq!(humanize_in("en-US", 25 * day, false), "25 days");
    assert_eq!(humanize_in("en-US", 26 * day, false), "a month");
    assert_eq!(humanize_in("en-US", 100 * day, false), "3 months");
    assert_eq!(humanize_in("en-US", 400 * day, false), "a year");
    assert_eq!(humanize_in("en-US", 800 * day, false), "2 years");
    assert_eq!(humanize_in("en-US", -day, true), "a day ago");
    assert_eq!(humanize_in("en-US", 3 * hour, true), "in 3 hours");
    assert_eq!(humanize_in("tr", 120_000, false), "2 dakika");
    assert_eq!(humanize_in("tr", 10_000, false), "birkaç saniye");
    assert_eq!(humanize_in("tr", -day, true), "bir gün önce");
    assert_eq!(humanize_in("de", 30 * hour, false), "ein Tag");
    assert_eq!(humanize_in("de", -30 * hour, true), "vor einem Tag");
    assert_eq!(humanize_in("ru", 2 * minute, false), "2 минуты");
    assert_eq!(humanize_in("ru", 5 * minute, true), "через 5 минут");
    assert_eq!(humanize_in("ru", -21 * hour, true), "21 час назад");
    assert_eq!(humanize_in("pl", 22 * minute, false), "22 minuty");
    assert_eq!(humanize_in("pl", 12 * minute, false), "12 minut");
    assert_eq!(humanize_in("cs", -3 * hour, true), "před 3 hodinami");
    assert_eq!(humanize_in("fi", 3 * hour, false), "kolmen tunnin");
    assert_eq!(humanize_in("fi", -3 * hour, true), "kolme tuntia sitten");
    assert_eq!(humanize_in("lt", -12 * minute, true), "prieš 12 minučių");
    assert_eq!(humanize_in("ro", 20 * minute, false), "20 de minute");
    assert_eq!(humanize_in("hu", -2 * day, true), "2 napja");
    assert_eq!(humanize_in("uk", hour, false), "годину");
    assert_eq!(humanize_in("hi", 3 * hour, false), "३ घंटे");
    assert_eq!(humanize_in("id", 3 * hour, false), "3 hours");
}

/// A text in parts is found as the one message with its `$link` (`LJzl+0`); a lone link is no tagged message.
#[test]
fn parts_find_their_whole_message() {
    use crate::parts::{Style, key_of};
    let text = [
        (
            "Due to system permissions, keybinds won't work during gameplay. To enable, install Discord System Helper. ",
            Style::Plain,
        ),
        ("Learn more", Style::Link),
    ];
    assert_eq!(key_of(&text), Some("LJzl+0"));
    assert_eq!(key_of(&[("Learn more", Style::Plain)]), None);
}

/// "<$p>Cancellation will take effect ... on <$b>{date}</>, ...</><$p>You can restart ...</>" (`X7i9D8`): one list of
/// runs per paragraph, the date bold inside the first.
#[test]
fn paragraphs_split_at_their_p_tags() {
    let when = Arg::When {
        date: "Dec 2, 2026".into(),
        time: String::new().into(),
    };
    let paragraphs = paragraph_runs("X7i9D8", &[("date", when)]);
    assert_eq!(paragraphs.len(), 2);
    assert_eq!(
        paragraphs[0][1],
        ("Dec 2, 2026".to_owned(), Some("$b".into()))
    );
    assert_eq!(
        paragraphs[1][0].0,
        "You can restart your subscription anytime."
    );
    assert_eq!(paragraph_runs("FClXh9", &[]).len(), 1);
}

/// The en-US catalog parses a message only when it is looked up, and what it parses is what a parse of the whole JSON
/// gives, key for key: the same nodes, the same text, and no message for a value of another shape.
#[test]
fn messages_parse_on_first_lookup_as_the_whole_catalog_would() {
    let json = EN_US_JSON;
    let lazy = Catalog::parse(DEFAULT_LOCALE, &[json]).unwrap();
    assert_eq!(lazy.parsed_count(), 0);
    assert!(lazy.get("no-such-key").is_none());
    assert_eq!(lazy.parsed_count(), 0);
    assert_eq!(
        lazy.get("cduTBL")
            .and_then(|message| message.text.as_deref()),
        Some("User Settings")
    );
    assert_eq!(lazy.parsed_count(), 1);
    // A pass over every message keeps nothing parsed.
    let mut seen = 0;
    lazy.each_message(|_, _| seen += 1);
    assert_eq!(lazy.parsed_count(), 1);
    let formatters = locale_data::formatters(DEFAULT_LOCALE);
    let whole: serde_json::Value = serde_json::from_str(json).unwrap();
    let whole = whole.as_object().unwrap();
    let mut messages = 0;
    for (key, value) in whole {
        let eager = ast::parse(value);
        let found = lazy.get(key);
        assert_eq!(found.is_some(), eager.is_some(), "{key}");
        if let (Some(found), Some(nodes)) = (found, eager) {
            messages += 1;
            let text = ast::needs_no_values(&nodes).then(|| format::plain(&nodes, &[], formatters));
            assert_eq!(found.nodes, nodes, "{key}");
            assert_eq!(found.text.as_deref(), text.as_deref(), "{key}");
        }
    }
    assert_eq!(seen, messages);
    assert_eq!(lazy.parsed_count(), whole.len());
}

/// Catalogs merged from several JSONs: a key given again takes the later value that is a message, keys with escapes
/// are found, and a JSON that is not an object is refused.
#[test]
fn merged_catalogs_keep_the_last_message_of_a_key() {
    let catalog = Catalog::parse(
        DEFAULT_LOCALE,
        &[
            r#"{"a": ["first"], "b": ["kept"], "c\u0041": ["escaped"]}"#,
            r#"{"a": ["second"], "b": 5}"#,
        ],
    )
    .unwrap();
    let text = |key: &str| catalog.get(key).and_then(|message| message.text.as_deref());
    assert_eq!(text("a"), Some("second"));
    assert_eq!(text("b"), Some("kept"));
    assert_eq!(text("cA"), Some("escaped"));
    let mut keys = Vec::new();
    catalog.each_message(|key, _| keys.push(key.to_owned()));
    assert_eq!(keys, ["b", "cA", "a"]);
    assert!(Catalog::parse(DEFAULT_LOCALE, &["[1, 2]"]).is_err());
    assert!(Catalog::parse(DEFAULT_LOCALE, &["{\"a\": "]).is_err());
}

#[test]
fn catalog_entry_stays_compact() {
    assert_eq!(std::mem::size_of::<Entry>(), 12);
    assert!(en_us().overflow.is_empty());
}

#[test]
fn baked_en_us_entries_match_runtime_parse() {
    let baked = en_us();
    assert!(matches!(baked.entries, Cow::Borrowed(_)));
    assert!(matches!(baked.sources, Cow::Borrowed(_)));
    let runtime =
        Catalog::from_static(DEFAULT_LOCALE, en_us_json().to_vec()).expect("runtime en-US parses");
    assert!(runtime.overflow.is_empty());
    assert!(!baked.entries.is_empty());
    assert_eq!(baked.entries.as_ref(), runtime.entries.as_ref());
}

/// `text-transform: uppercase` follows the root `lang`: a Turkish `i` keeps its dot, other locales use the default
/// mapping.
#[test]
fn uppercase_keeps_the_turkish_dotted_i() {
    assert_eq!(
        uppercase_in("tr", "Nitro ile Bir Dünya Dolusu Avantajın Kilidini Aç"),
        "NİTRO İLE BİR DÜNYA DOLUSU AVANTAJIN KİLİDİNİ AÇ"
    );
    assert_eq!(uppercase_in("en-US", "Unlock a World"), "UNLOCK A WORLD");
    assert_eq!(uppercase_in("de", "Straße"), "STRASSE");
    assert_eq!(lowercase_in("tr", "Mobil Işık İpucu"), "mobil ışık ipucu");
    assert_eq!(lowercase_in("en-US", "Mobile Idle"), "mobile idle");
}

/// A text composed in code around values is found by its words; a literal message has no skeleton.
#[test]
fn template_skeletons_name_their_message() {
    let hole = TEMPLATE_HOLE;
    let key = template_key(&format!("Cooldown until {hole}")).expect("a templated message");
    assert!(en_us_text(key).is_none(), "{key} takes a value");
    assert!(template_key(&format!("Settings{hole}")).is_none());
    assert!(template_key("Settings").is_none());
}

fn own_value(message: &str) -> serde_json::Value {
    serde_json::from_str(&own::json(message).expect("a message")).expect("JSON")
}

#[test]
fn own_messages_have_the_form_of_the_official_ones() {
    let value = |json: &str| serde_json::from_str::<serde_json::Value>(json).unwrap();
    assert_eq!(own_value(r#"Save "it""#), value(r#"["Save \"it\""]"#));
    assert_eq!(own_value("{a} of {b, number}"), value(r#"[[1,"a"]," of ",[2,"b"]]"#));
    assert_eq!(own_value("A <b>bold {a}</b> #1"), value(r##"["A ",[8,"$b",["bold ",[1,"a"]]]," #1"]"##));
    assert_eq!(
        own_value("{n, plural, one {# file} other {# files}} left"),
        value(r#"[[6,"n",{"one":[[7]," file"],"other":[[7]," files"]},0,"cardinal"]," left"]"#)
    );
    assert_eq!(own_value("{k, select, a {x} other {}}"), value(r#"[[5,"k",{"a":["x"],"other":[]}]]"#));
    assert_eq!(own_value(r"\{a\} \<b> 1 < 2\nnext"), value(r#"["{a} <b> 1 < 2\nnext"]"#));
    for wrong in ["{a", "a}", "<b>a", "a</b>", "<b>a</i>", "{a, plural, one {x}}", "{a, date}", r"\a", "{}"] {
        assert!(own::json(wrong).is_err(), "{wrong:?} is taken");
    }
    assert_eq!(own::literal("two \u{2026}").unwrap().as_deref(), Some("two \u{2026}"));
    assert_eq!(own::literal("a <b>b</b>").unwrap(), None);
    assert_eq!(own::read("# x\n\na.b = c = d\n").unwrap(), [("a.b", "c = d")]);
    assert!(own::read("ab = c").is_err());
    assert!(own::read("a.b c").is_err());
}

/// The own messages of a language: every one is there, none that English lacks, each with the values and tags of the
/// English one, and with the plural forms the language has.
#[test]
fn own_messages_say_the_same_in_every_language() {
    fn names(locale: &str, nodes: &[Node], out: &mut std::collections::BTreeSet<String>) {
        for node in nodes {
            match node {
                Node::Text(_) | Node::Pound => {}
                Node::Argument(name) | Node::Number(name, _) | Node::Date(name, _) | Node::Time(name, _) => {
                    out.insert(name.to_string());
                }
                Node::Select(name, options) | Node::Plural { name, options, .. } => {
                    let mut forms: Vec<&str> = options.iter().map(|(form, _)| &**form).collect();
                    forms.sort_unstable();
                    // Russian counts in four forms where English has two.
                    if locale == "ru" && matches!(node, Node::Plural { .. }) && forms.contains(&"one") {
                        let more = ["few", "many"];
                        assert!(more.iter().all(|form| forms.contains(form)), "{name}: only {forms:?}");
                        forms.retain(|form| !more.contains(form));
                    }
                    out.insert(format!("{name}: {}", forms.join(", ")));
                    options.iter().for_each(|(_, nodes)| names(locale, nodes, out));
                }
                Node::Tag { name, children, .. } => {
                    out.insert(format!("<{name}>"));
                    names(locale, children, out);
                }
            }
        }
    }
    let of = |locale: &str, message: &Message| {
        let mut out = std::collections::BTreeSet::new();
        names(locale, &message.nodes, &mut out);
        out
    };
    let english: serde_json::Map<String, serde_json::Value> = serde_json::from_str(OWN_EN_US_JSON).unwrap();
    assert!(!english.is_empty() && LANGUAGES.iter().any(|own| own.locale == "tr"));
    let mut wrong = Vec::new();
    for Language { locale, .. } in &LANGUAGES {
        assert!(known(locale).is_some(), "{locale} is no language of the client");
        let catalog = own(locale).unwrap();
        for key in english.keys() {
            match catalog.get(key) {
                Some(message) if of(locale, message) != of(DEFAULT_LOCALE, en_us().get(key).unwrap()) => {
                    wrong.push(format!("{locale} {key}: other values or tags"));
                }
                None => wrong.push(format!("{locale} {key}: missing")),
                Some(_) => {}
            }
        }
        for key in catalog.keys() {
            let message = catalog.get(key).unwrap_or_else(|| panic!("{locale} {key} is no message"));
            if own::official(key) {
                match en_us().get(key) {
                    Some(english) if of(locale, message) == of(DEFAULT_LOCALE, english) => {}
                    Some(_) => wrong.push(format!("{locale} {key}: other values or tags")),
                    None => wrong.push(format!("{locale} {key}: no official message")),
                }
            } else if !english.contains_key(key) {
                wrong.push(format!("{locale} {key}: not in English"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A text that reads as in English is listed in `data/tests/own-same.txt`: names, codecs, words both languages have.
#[test]
fn own_messages_are_not_left_in_english() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/data/own/");
    let read = |file: &str| std::fs::read_to_string(format!("{folder}{file}")).unwrap();
    let english = read("en-US.txt");
    let english: HashMap<_, _> = own::read(&english).unwrap().into_iter().collect();
    let same: std::collections::HashSet<&str> = include_str!("../data/tests/own-same.txt").lines().collect();
    let words = |text: &str| {
        let mut inside = 0;
        let outside = text.chars().map(|letter| {
            inside += i32::from(letter == '{') - i32::from(letter == '}');
            if inside == 0 { letter } else { ' ' }
        });
        let outside: String = outside.collect();
        outside.split(|letter: char| !letter.is_alphabetic()).any(|word| word.len() > 1)
    };
    let mut wrong = Vec::new();
    for file in std::fs::read_dir(folder).unwrap() {
        let file = file.unwrap().file_name().into_string().unwrap();
        if file == "en-US.txt" {
            continue;
        }
        for (key, text) in own::read(&read(&file)).unwrap() {
            if english.get(key) == Some(&text) && words(text) && !same.contains(text) {
                wrong.push(format!("{file} {key}: {text}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn own_messages_stand_beside_the_official_ones() {
    let official: serde_json::Map<String, serde_json::Value> = serde_json::from_str(EN_US_JSON).unwrap();
    assert!(!official.keys().any(|key| key.contains('.')), "an official key has a dot");
    let mut seen = HashMap::new();
    for (text, key) in OWN_TEXTS {
        if let Some(other) = seen.insert(*text, *key) {
            // Two keys for one English text are for a language that says it in two ways.
            let apart = LANGUAGES.iter().filter_map(|Language { locale, .. }| own(locale)).any(|catalog| {
                catalog.get(other).map(|message| &message.text) != catalog.get(key).map(|message| &message.text)
            });
            assert!(apart, "{other} and {key} both read {text:?}, one is enough");
        }
    }
    // Without the official catalog of the language, by its text and by its key.
    assert_eq!(resolve("Update channel", "tr", None), Resolved::One("Güncelleme kanalı"));
    assert_eq!(resolve("Update channel", "it", None), Resolved::One("Update channel"));
    let (locale, _, message) = entry_in("tr", None, "splash.starting").unwrap();
    assert_eq!((locale, message.text.as_deref()), ("tr", Some("Başlatılıyor…")));
    let (locale, _, message) = entry_in("it", None, "splash.starting").unwrap();
    assert_eq!((locale, message.text.as_deref()), (DEFAULT_LOCALE, Some("Starting…")));
    // An official message its language lacks, by its text and by its key.
    assert_eq!(resolve("View Poll", "tr", None), Resolved::One("Anketi Görüntüle"));
    let (locale, _, message) = entry_in("tr", None, "ufIDIx").unwrap();
    assert_eq!((locale, message.text.as_deref()), ("tr", Some("Kazanan yanıt")));
    // Latin American Spanish reads the Spanish ones, and writes its own numbers in them.
    assert_eq!(resolve("Update channel", "es-419", None), resolve("Update channel", "es-ES", None));
    let (locale, _, message) = entry_in("es-419", None, "splash.starting").unwrap();
    assert_eq!((locale, message.text.as_deref()), ("es-419", Some("Iniciando\u{2026}")));
    // A text an official message reads as well is found by its key alone.
    assert_eq!(en_us_text("gravecord.open"), Some("Open"));
    assert!(keys_of("Open").all(|key| !key.contains('.')));
    assert_eq!(keys_of("Update channel").collect::<Vec<_>>(), ["gravecord.channel"]);
}

/// `data/tests/numbers.txt` holds what `Intl.NumberFormat` answers: locale, kind, the input and the text.
#[test]
fn numbers_are_written_as_intl_writes_them() {
    let mut wrong = Vec::new();
    let mut count = 0;
    for line in include_str!("../data/tests/numbers.txt").lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        let [code, kind, input, expected] = parts[..] else {
            panic!("a line of four parts: {line}");
        };
        let input: Vec<&str> = input.split(' ').collect();
        let value = || input[0].parse::<f64>().unwrap();
        let found = match kind {
            "count" => count_in(code, input[0].parse().unwrap()),
            "fixed" => fixed_in(code, value(), input[1].parse().unwrap()),
            "percent" => percent_in(code, value() * 100., 0),
            "price" => {
                let digits: u8 = input[1].parse().unwrap();
                currency_in(code, input[0].parse().unwrap(), digits.into(), digits, input[2])
            }
            "compact" => compact_in(code, value(), None),
            "duration" => narrow_duration_in(code, input[0].parse().unwrap()),
            other => panic!("unknown kind {other}"),
        };
        count += 1;
        if found != expected {
            wrong.push(format!("{code} {kind} {input:?}: {found:?}, not {expected:?}"));
        }
    }
    assert!(count > 3_000);
    assert!(wrong.is_empty(), "{} wrong\n{}", wrong.len(), wrong.join("\n"));
}

/// A count that is written in the language's grouping before a message takes it stays that number: "509.333" is not
/// 509 and a third, and it has the plural form of a large number.
#[test]
fn a_grouped_number_in_a_message_stays_what_it_is() {
    let number = own_value("{n, number}");
    let plural = own_value("{n, plural, one {# one} few {# few} many {# many} other {# other}}");
    let print = |code: &str, value: &serde_json::Value, given: &str| {
        let nodes = ast::parse(value).unwrap();
        format::plain(&nodes, &[("n", Arg::from(given))], locale_data::formatters(code))
    };
    for code in locales() {
        for value in [7, 999, 1_420, 509_333, 2_705_459] {
            let written = count_in(code, value);
            assert_eq!(print(code, &number, &written), written, "{code}");
            assert_eq!(print(code, &number, &value.to_string()), written, "{code}");
            assert!(print(code, &plural, &written).starts_with(&written), "{code}");
        }
    }
    assert_eq!(print("de", &number, "509.333"), "509.333");
    assert_eq!(print("ru", &plural, &count_in("ru", 1_002)), format!("{} few", count_in("ru", 1_002)));
    assert_eq!(print("de", &number, "1.5"), "1,5");
    assert_eq!(print("de", &number, "1,5"), "1,5");
    assert_eq!(print("en-US", &number, "1.234"), "1.234");
}

/// Amounts and exponents of a billing answer are not checked before they are shown.
#[test]
fn a_price_that_makes_no_sense_is_still_written() {
    for (amount, exponent) in [(i64::MIN, 40), (i64::MAX, 0), (999, 200), (0, u32::MAX)] {
        for code in ["en-US", "tr", "nl", "de"] {
            assert!(currency_in(code, amount, exponent, 2, "USD").contains('$'));
        }
    }
    assert_eq!(currency_in("tr", 999, 2, 2, "ZZZ"), "ZZZ\u{a0}9,99");
    assert_eq!(count_in("de", i64::MIN), "-9.223.372.036.854.775.808");
}
