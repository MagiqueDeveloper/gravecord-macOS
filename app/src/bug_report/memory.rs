//! `memory.txt` of a report: what holds the app's memory when the report is saved (`crate::mem_report`), how much is
//! turned on, how large the parts of the data folder are and which settings take the most room. It has counts, bytes
//! and the names the app itself gives its files and settings, never the name or id of an account, a person, a server
//! or a file of the user's.

use crate::mem_report::{self, Row};
use crate::mem_size::{Size, json_len};
use serde::de::{Deserialize, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the walk over the heap may stop the threads that allocate. A heap of some hundred thousand blocks is
/// through by then.
const HEAP_WALK: Duration = Duration::from_millis(50);

/// The files of the data folder that are looked at before the rest is left out.
const MOST_FILES: usize = 200_000;

/// How many settings, and how many plugins' settings, are listed.
const LISTED: usize = 10;

/// What the app calls the parts of its data folder, and a few parts of those. A file in a folder counts for the
/// folder unless it has a line of its own.
const PARTS: &[&str] = &[
    "MessageLoggerData",
    "MessageLoggerData/messages.json",
    "MessageLoggerData/savedImages",
    "bad-domains.bin",
    "cache",
    "captcha",
    "clip-strips",
    "clips",
    "cookies.json",
    "custom_icon.png",
    "detectables.blocklist.json",
    "detectables.games.json",
    "detectables.json",
    "detectables.meta.json",
    "detectables.nonGames.json",
    "edit-users",
    "favorite_anything.json",
    "fonts",
    "fonts/external",
    "global-badges.v1.bin",
    "img-cache",
    "intl",
    "irememberyou.json",
    "latency",
    "login-art",
    "logs",
    "mem-report.txt",
    "models",
    "more_stickers.json",
    "music_controls_lyrics.json",
    "pages",
    "panic.log",
    "plugins",
    "plugins/better_image_editor",
    "plugins/gif_collections.json",
    "plugins/voice-message-transcriber",
    "reports",
    "scratch",
    "shop-art",
    "sidebar_chat.json",
    "sounds",
    "start-members.json",
    "start-messages.json",
    "start-pictures",
    "start-ready.json",
    "start-ready.json.zst",
    "start-wishlists.json.zst",
    "storage.json",
    "themes",
    "themes/.cache",
    "tls_profile.json",
    "update",
    "userpfp.v1.bin",
    "usrbg.v1.bin",
    "voice",
    "webview",
];

/// What the main view knows, gathered on the window's thread.
pub(crate) struct Held {
    pub rows: Vec<Row>,
    pub unfocused: bool,
    pub counts: Counts,
    /// How long gathering this took.
    pub took: Duration,
}

/// How much there is of what a session can have a lot of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub plugins: usize,
    /// The switch over all plugins is off.
    pub plugins_held_off: bool,
    pub themes: usize,
    /// The bytes of Quick CSS in use.
    pub quick_css: usize,
    /// The bytes of the decoded wallpaper, when there is one.
    pub wallpaper: Option<usize>,
    pub logged_messages: usize,
    pub servers: usize,
    /// The channels whose messages are held.
    pub channels: usize,
}

fn mib(bytes: u64) -> String {
    format!("{:.2} MiB", bytes as f64 / 1_048_576.)
}

/// The text. It reads the address space and the disk: not for the window's thread.
pub(super) fn text(held: &Held, data: &Path) -> String {
    let began = Instant::now();
    let process = mem_report::process(Some(HEAP_WALK));
    let walked = began.elapsed();
    let mut out = format!(
        "gathered on the window's thread in {:.1} ms; the process was read beside it in {} ms, of which the heap was held for {} ms{}\n",
        held.took.as_secs_f64() * 1000.,
        walked.as_millis(),
        process.heap_held.as_millis(),
        if process.heap_cut {
            " (not all of it was looked at: some of its large blocks may count as other private allocations below)"
        } else {
            ""
        }
    );
    out.push_str(&counts_text(&held.counts));
    out.push('\n');
    out.push_str(&mem_report::render(
        &process,
        &held.rows,
        held.unfocused,
        mem_report::uptime_secs(),
        "saved with the report",
    ));
    out.push_str(&folder_text(&folder(data, MOST_FILES)));
    out.push('\n');
    out.push_str(&settings_text(&data.join("storage.json")));
    out
}

fn counts_text(counts: &Counts) -> String {
    let Counts {
        plugins,
        plugins_held_off,
        themes,
        quick_css,
        wallpaper,
        logged_messages,
        servers,
        channels,
    } = *counts;
    let held_off = if plugins_held_off { " (all held off)" } else { "" };
    let wallpaper = match wallpaper {
        Some(bytes) => format!("a wallpaper of {} decoded", mib(bytes as u64)),
        None => "no wallpaper".to_owned(),
    };
    format!(
        "plugins on: {plugins}{held_off}, themes on: {themes}, custom CSS: {quick_css} bytes, {wallpaper}\n\
         messages in the message log: {logged_messages}, servers: {servers}, channels with messages: {channels}\n"
    )
}

/// The sizes of the data folder's parts.
struct Folder {
    /// Files and bytes of each of [`PARTS`].
    parts: Vec<Size>,
    /// Those with another name.
    other: Size,
    /// There were more files than were looked at.
    cut: bool,
}

/// Counts the files under `data`, at most `most` of them; links are not followed.
fn folder(data: &Path, most: usize) -> Folder {
    let mut found = Folder {
        parts: vec![Size::default(); PARTS.len()],
        other: Size::default(),
        cut: false,
    };
    let part_of = |name: &str| PARTS.iter().position(|part| *part == name);
    let mut left = most;
    // A folder, its name below the data folder while a part can still be named in it, and the part it counts for.
    let mut folders: Vec<(PathBuf, Option<String>, Option<usize>)> =
        vec![(data.to_owned(), Some(String::new()), None)];
    while let Some((path, name, part)) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(path) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let own = name.as_ref().map(|name| format!("{name}{}", entry.file_name().to_string_lossy()));
            let part = own.as_deref().and_then(part_of).or(part);
            if kind.is_dir() {
                let top = name.as_deref() == Some("") && part.is_some();
                let below = own.filter(|_| top).map(|own| own + "/");
                folders.push((entry.path(), below, part));
            } else if kind.is_file() {
                if left == 0 {
                    found.cut = true;
                    return found;
                }
                left -= 1;
                let bytes = entry.metadata().map_or(0, |known| known.len());
                let size = match part {
                    Some(part) => &mut found.parts[part],
                    None => &mut found.other,
                };
                size.add(1, bytes as usize);
            }
        }
    }
    found
}

fn folder_text(folder: &Folder) -> String {
    let mut parts: Vec<(&str, Size)> = PARTS
        .iter()
        .copied()
        .zip(folder.parts.iter().copied())
        .chain([("everything else", folder.other)])
        .filter(|(_, size)| size.items > 0)
        .collect();
    parts.sort_by_key(|(_, size)| std::cmp::Reverse(size.bytes));
    let mut out = "== data folder, on the disk\n".to_owned();
    for (name, size) in parts {
        out.push_str(&format!(
            "  {name:<36} {:>8} files {:>14}\n",
            size.items,
            mib(size.bytes as u64)
        ));
    }
    if folder.cut {
        out.push_str(&format!("  only the first {MOST_FILES} files were counted\n"));
    }
    out
}

/// The part of a setting's name that is the same for everyone: what follows an id, or starts one, is left out.
fn shared_name(key: &str) -> String {
    const LONGEST: usize = 48;
    /// More digits in a row than a name of the app's has.
    const DIGITS: usize = 5;
    let mut end = key.len();
    let mut digits = 0;
    for (at, letter) in key.char_indices() {
        digits = if letter.is_ascii_digit() { digits + 1 } else { 0 };
        if digits == DIGITS {
            end = at + 1 - DIGITS;
            break;
        }
        if at >= LONGEST || !(letter.is_ascii_alphanumeric() || matches!(letter, '-' | '_' | '.')) {
            end = at;
            break;
        }
    }
    if end == key.len() {
        return key.to_owned();
    }
    format!("{}...", key[..end].trim_end_matches(['-', '_', '.']))
}

/// The sizes of the settings as compact JSON: by their shared name, how many there are and their bytes.
#[derive(Debug, Default)]
struct Settings {
    keys: BTreeMap<String, Size>,
    /// The part of each plugin in the key that holds the plugins' settings.
    plugins: BTreeMap<String, Size>,
}

impl<'de> Deserialize<'de> for Settings {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Keys;
        impl<'de> Visitor<'de> for Keys {
            type Value = Settings;

            fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
                out.write_str("the settings")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Settings, A::Error> {
                let mut out = Settings::default();
                while let Some(key) = map.next_key::<String>()? {
                    let length = if key == "plugins" {
                        let value = map.next_value::<Value>()?;
                        for (id, own) in value["plugins"].as_object().into_iter().flatten() {
                            let id = if crate::plugins::registry_has(id) { id } else { "of no plugin here" };
                            out.plugins.entry(id.to_owned()).or_default().add(1, json_len(own));
                        }
                        json_len(&value)
                    } else {
                        map.next_value::<Length>()?.0
                    };
                    out.keys.entry(shared_name(&key)).or_default().add(1, length);
                }
                Ok(out)
            }
        }
        from.deserialize_map(Keys)
    }
}

/// How long a JSON value is without spaces, found without holding it.
struct Length(usize);

impl<'de> Deserialize<'de> for Length {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Count;
        impl<'de> Visitor<'de> for Count {
            type Value = Length;

            fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
                out.write_str("a value")
            }

            fn visit_unit<E>(self) -> Result<Length, E> {
                Ok(Length("null".len()))
            }

            fn visit_bool<E>(self, value: bool) -> Result<Length, E> {
                Ok(Length(value.to_string().len()))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Length, E> {
                Ok(Length(value.to_string().len()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Length, E> {
                Ok(Length(value.to_string().len()))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Length, E> {
                Ok(Length(value.to_string().len()))
            }

            fn visit_str<E>(self, value: &str) -> Result<Length, E> {
                let escaped = value.bytes().filter(|byte| matches!(byte, b'"' | b'\\' | b'\n' | b'\r' | b'\t'));
                Ok(Length(value.len() + escaped.count() + 2))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Length, A::Error> {
                let mut length = 1;
                while let Some(Length(each)) = list.next_element()? {
                    length += each + 1;
                }
                Ok(Length(length.max(2)))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Length, A::Error> {
                let mut length = 1;
                while let Some((Length(key), Length(value))) = map.next_entry()? {
                    length += key + value + 2;
                }
                Ok(Length(length.max(2)))
            }
        }
        from.deserialize_any(Count)
    }
}

/// The settings that take the most room.
fn settings_text(file: &Path) -> String {
    let read = std::fs::File::open(file).map_err(|error| error.kind().to_string());
    let read = read.and_then(|file| {
        let mut from = serde_json::Deserializer::from_reader(BufReader::with_capacity(1 << 16, file));
        // The error's own text can quote the file.
        Settings::deserialize(&mut from).map_err(|error| format!("broken in line {}", error.line()))
    });
    let settings = match read {
        Ok(settings) => settings,
        Err(why) => return format!("== settings: storage.json could not be read: {why}\n"),
    };
    let mut all = Size::default();
    settings.keys.values().for_each(|size| all.add(size.items, size.bytes));
    let mut out = format!("== settings: {} of {} in all, the largest\n", all.items, mib(all.bytes as u64));
    out.push_str(&largest(&settings.keys));
    if !settings.plugins.is_empty() {
        out.push_str("== settings of plugins, the largest\n");
        out.push_str(&largest(&settings.plugins));
    }
    out
}

fn largest(sizes: &BTreeMap<String, Size>) -> String {
    let mut sizes: Vec<(&String, &Size)> = sizes.iter().collect();
    sizes.sort_by_key(|(_, size)| std::cmp::Reverse(size.bytes));
    let mut out = String::new();
    for (name, size) in sizes.into_iter().take(LISTED) {
        let several = if size.items > 1 { format!(" in {}", size.items) } else { String::new() };
        out.push_str(&format!("  {name:<52} {:>10} bytes{several}\n", size.bytes));
    }
    out
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::mem_report::Accuracy;
    use serde_json::json;

    /// What a main view with one large store could have said.
    pub(in super::super) fn held() -> Held {
        Held {
            rows: vec![Row {
                name: "images.decoded",
                size: Size { items: 3, bytes: 5 << 20 },
                accuracy: Accuracy::Exact,
                detail: false,
            }],
            unfocused: false,
            counts: Counts {
                plugins: 12,
                themes: 2,
                quick_css: 90,
                wallpaper: Some(8 << 20),
                logged_messages: 4_321,
                servers: 34,
                channels: 7,
                ..Counts::default()
            },
            took: Duration::from_micros(1_500),
        }
    }

    fn put(file: PathBuf, bytes: usize) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, vec![b' '; bytes]).unwrap();
    }

    /// The line of `text` that starts with `name`, its spaces made one.
    fn line(text: &str, name: &str) -> String {
        let line = text.lines().find(|line| line.trim_start().split(' ').next() == Some(name));
        let line = line.unwrap_or_else(|| panic!("no {name} in {text}"));
        line.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn the_text_tells_what_holds_the_memory_and_names_no_one() {
        let data = std::env::temp_dir().join(format!("gravecord-memory-zorblat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        put(data.join("img-cache/ab/112233445566778899"), 3 << 20);
        put(data.join("img-cache/cd/picture"), 1 << 20);
        put(data.join("MessageLoggerData/messages.json"), 2 << 20);
        put(data.join("MessageLoggerData/savedImages/998877665544332211.png"), 1 << 19);
        put(data.join("MessageLoggerData/notes of zorblat.txt"), 1 << 18);
        put(data.join("themes/zorblat's theme.css"), 1 << 18);
        put(data.join("pictures of zorblat/logs/one.png"), 1 << 20);
        put(data.join("wimsel to zorblat.txt"), 10);
        let settings = json!({
            "plugins": {"master": true, "plugins": {
                "MessageLoggerEnhanced": {"enabled": true, "settings": {"whitelistedIds": "112233445566778899"}},
                "zorblat's own": {"enabled": true},
            }},
            "DraftStore": {"112233445566778899": {"draft": "a quindle for zorblat ".repeat(500)}},
            "desktopTabs:112233445566778899": ["zorblat"],
            "desktopTabs:998877665544332211": ["zorblat"],
            "plugin-kept-guilds-112233445566778899": {"998877665544332211": "server of zorblat"},
            "small": 1,
        });
        std::fs::write(data.join("storage.json"), settings.to_string()).unwrap();

        let text = text(&held(), &data);
        assert!(text.starts_with("gathered on the window's thread in 1.5 ms;"), "{text}");
        assert!(text.contains("plugins on: 12, themes on: 2, custom CSS: 90 bytes, a wallpaper of 8.00 MiB decoded\n"), "{text}");
        assert!(text.contains("messages in the message log: 4321, servers: 34, channels with messages: 7\n"), "{text}");
        assert!(text.contains("== memory report, saved with the report, "), "{text}");
        assert_eq!(line(&text, "images.decoded"), "images.decoded 3 items 5.0 MiB (exact)");
        assert_eq!(line(&text, "img-cache"), "img-cache 2 files 4.00 MiB");
        assert_eq!(line(&text, "MessageLoggerData/messages.json"), "MessageLoggerData/messages.json 1 files 2.00 MiB");
        assert_eq!(line(&text, "MessageLoggerData/savedImages"), "MessageLoggerData/savedImages 1 files 0.50 MiB");
        assert_eq!(line(&text, "MessageLoggerData"), "MessageLoggerData 1 files 0.25 MiB");
        assert_eq!(line(&text, "themes"), "themes 1 files 0.25 MiB");
        assert_eq!(line(&text, "everything"), "everything else 2 files 1.00 MiB");
        let drafts = settings["DraftStore"].to_string().len();
        assert_eq!(line(&text, "DraftStore"), format!("DraftStore {drafts} bytes"));
        let tabs = 2 * json!(["zorblat"]).to_string().len();
        assert_eq!(line(&text, "desktopTabs..."), format!("desktopTabs... {tabs} bytes in 2"));
        assert!(line(&text, "plugin-kept-guilds...").ends_with("bytes"));
        assert!(line(&text, "MessageLoggerEnhanced").ends_with("bytes"));
        for private in ["zorblat", "quindle", "1122334455", "9988776655", "wimsel"] {
            assert!(!text.contains(private), "{private} is in {text}");
        }
        assert!(!text.contains(&*data.to_string_lossy()));
        if let Some(home) = crate::storage::home_dir() {
            assert!(!text.contains(&*home.to_string_lossy()));
        }
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn a_large_folder_is_not_counted_to_its_end() {
        let data = std::env::temp_dir().join(format!("gravecord-memory-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        for name in 0..5 {
            put(data.join(format!("logs/{name}.log")), 1);
        }
        let all = folder(&data, 5);
        assert!(!all.cut);
        assert_eq!(all.parts[PARTS.iter().position(|part| *part == "logs").unwrap()], Size { items: 5, bytes: 5 });
        let some = folder(&data, 3);
        assert!(some.cut);
        assert!(folder_text(&some).contains("only the first"));
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn a_setting_is_named_without_the_id_in_it() {
        for (key, name) in [
            ("start.theme_2026", "start.theme_2026"),
            ("desktopTabs:123", "desktopTabs..."),
            ("kept-guilds-123456789", "kept-guilds..."),
            ("123456789-kept", "..."),
            ("a person", "a..."),
        ] {
            assert_eq!(shared_name(key), name);
        }
    }

    #[test]
    fn settings_that_cannot_be_read_are_said_to_be() {
        let file = std::env::temp_dir().join(format!("gravecord-memory-settings-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        assert!(settings_text(&file).contains("could not be read"));
        std::fs::write(&file, "{\"private\": nonsense}").unwrap();
        let text = settings_text(&file);
        assert!(text.contains("broken in line 1") && !text.contains("private"), "{text}");
        std::fs::remove_file(&file).unwrap();
    }
}
