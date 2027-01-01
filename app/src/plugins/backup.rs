//! Backup & Restore: reads an Equicord or Vencord settings backup and our own export, writes our own export.
//!
//! An Equicord "Backup & Restore" file is `{ settings, quickCss, dataStore }` (Vencord's `exportSettings` in
//! `src/utils/settingsSync.ts`); a settings-only export is the `settings` object alone. Its `settings.plugins` maps a
//! plugin's name to `{ enabled, ...its settings }`. Only that part is read: Quick CSS and themes have no equivalent
//! here, and the data store holds other services' login tokens and logs, which are never copied.

use super::native;
use super::registry::def;
use super::state::{Entry, State};
use serde_json::{Map, Value, json};

/// The `format` field of our own export.
const FORMAT: &str = "gravecord-plugins";
const VERSION: u64 = 1;

/// The one data store key an import reads (VoiceStats' `storageKey`).
const VOICE_TOTALS_KEY: &str = "VoiceStats_totals";

/// Bounds on the two plugins' own data an import brings along ([`pinned_categories`], [`folder_icons`]).
const MAX_ACCOUNTS: usize = 50;
const MAX_CATEGORIES: usize = 100;
const MAX_PINNED: usize = 1000;
const MAX_NAME: usize = 100;
const MAX_FOLDERS: usize = 500;
const MAX_ICON_URL: usize = 2048;
/// A picture kept in the file itself (`data:image/...`), and all of them together.
const MAX_ICON_DATA: usize = 1024 * 1024;
const MAX_ALL_ICON_DATA: usize = 8 * 1024 * 1024;

/// What an import did.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Report {
    /// Ported plugins the file set, and how many of them it turned on.
    pub ported: Vec<&'static str>,
    pub turned_on: usize,
    /// Plugins the file turns on that are not ported yet. Their settings are kept (as are those of the ones it has
    /// off, `kept_off` of them), so a later port starts from them.
    pub kept: Vec<String>,
    pub kept_off: usize,
    /// Plugins the file turns on whose feature the app has without one ([`super::native`]).
    pub built_in: Vec<String>,
    /// `Plugin.setting` values the file had that cannot be that setting's (left at what they were).
    pub invalid: Vec<String>,
    /// Parts of the file that were not read.
    pub skipped: Vec<&'static str>,
    /// VoiceStats' totals from the data store (`VoiceStats_totals`, user id to seconds), for the caller to keep.
    pub voice_totals: Option<Value>,
    /// PinDMs' categories by account (`userBasedCategoryList`), for the caller to keep.
    pub pinned_categories: Option<Value>,
    /// CustomFolderIcons' pictures by folder (`folderIcons`), for the caller to keep.
    pub folder_icons: Option<Value>,
    /// EditUsers' edits by person (`users`), for the caller to keep.
    pub edited_users: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ImportError {
    /// Not a backup of any kind this reads.
    NotABackup,
    /// Our format, from a newer version of the app.
    NewerVersion(u64),
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImportError::NotABackup => formatter.write_str(dc_intl::tr("This file is not a plugin backup.")),
            ImportError::NewerVersion(version) => {
                formatter.write_str(&dc_intl::msg!("plugin.backup.newer", version = version))
            }
        }
    }
}

/// Our own export of the plugin state.
pub(crate) fn export(state: &State) -> Value {
    let mut value = state.to_value();
    if let Some(object) = value.as_object_mut() {
        object.insert("format".to_owned(), json!(FORMAT));
        object.insert("version".to_owned(), json!(VERSION));
    }
    value
}

/// Applies a backup to `state`. Plugins the file names replace their entries; plugins it does not name are left as
/// they are.
pub(crate) fn import(state: &mut State, file: &Value) -> Result<Report, ImportError> {
    if file.get("format").and_then(Value::as_str) == Some(FORMAT) {
        let version = file.get("version").and_then(Value::as_u64).unwrap_or(0);
        if version > VERSION {
            return Err(ImportError::NewerVersion(version));
        }
        return Ok(import_ours(state, file));
    }
    // A whole backup carries `settings`; a settings-only export is that object itself.
    let settings = match file.get("settings") {
        Some(settings) if settings.get("plugins").is_some() => settings,
        _ => file,
    };
    let Some(plugins) = settings.get("plugins").and_then(Value::as_object) else {
        return Err(ImportError::NotABackup);
    };
    let mut report = Report::default();
    for (id, entry) in plugins {
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let enabled = entry.get("enabled").and_then(Value::as_bool);
        let favorite = entry.get("isFavorite").and_then(Value::as_bool);
        let mut settings: Map<String, Value> = entry
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "enabled" | "isFavorite"))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        // Three plugins keep their data among their settings there and in a place of its own here.
        if id == "PinDMs"
            && let Some(list) = settings.remove("userBasedCategoryList")
        {
            report.pinned_categories = pinned_categories(&list);
        }
        if id == "CustomFolderIcons"
            && let Some(icons) = settings.remove("folderIcons")
        {
            report.folder_icons = folder_icons(&icons);
        }
        if id == "EditUsers"
            && let Some(users) = settings.remove("users")
        {
            report.edited_users = super::edit_users::checked(&users);
        }
        // A plugin renamed upstream goes to the one it is here, unless the file has that one too.
        let id = native::renamed(id)
            .filter(|known| !plugins.contains_key(*known))
            .unwrap_or(id);
        apply(state, &mut report, id, enabled, favorite, settings);
    }
    if file
        .get("quickCss")
        .and_then(Value::as_str)
        .is_some_and(|css| !css.is_empty())
        || settings
            .get("enabledThemes")
            .and_then(Value::as_array)
            .is_some_and(|themes| !themes.is_empty())
        || settings
            .get("themeLinks")
            .and_then(Value::as_array)
            .is_some_and(|links| !links.is_empty())
    {
        report.skipped.push(dc_intl::tr("Quick CSS and themes"));
    }
    if let Some(store) = file.get("dataStore") {
        // The data store is a list of `[key, value]`. One key is read, by name: VoiceStats' totals (user ids and
        // seconds). Everything else there (logs, other services' logins) is never copied.
        report.voice_totals = store.as_array().and_then(|entries| {
            entries
                .iter()
                .find_map(|entry| match entry.as_array()?.as_slice() {
                    [key, value] if key.as_str() == Some(VOICE_TOTALS_KEY) && value.is_object() => {
                        Some(value.clone())
                    }
                    _ => None,
                })
        });
        if store.as_array().is_some_and(|entries| {
            entries
                .iter()
                .any(|entry| entry[0].as_str() != Some(VOICE_TOTALS_KEY))
        }) {
            report
                .skipped
                .push(dc_intl::tr("plugin data (logs and other services' logins)"));
        }
    }
    report.ported.sort_unstable();
    report.kept.sort_unstable();
    report.built_in.sort_unstable();
    report.invalid.sort_unstable();
    Ok(report)
}

/// A user, channel or folder id as the app writes it.
fn plain_id(text: &str) -> Option<u64> {
    text.parse::<u64>()
        .ok()
        .filter(|id| *id != 0 && id.to_string() == text)
}

/// PinDMs' `userBasedCategoryList` (`Record<userId, Category[]>`), built again field by field: only the five fields
/// of a category are read, and an entry that cannot be one is left out.
fn pinned_categories(list: &Value) -> Option<Value> {
    let mut accounts = Map::new();
    for (account, categories) in list.as_object()? {
        if accounts.len() == MAX_ACCOUNTS {
            break;
        }
        let (Some(_), Some(categories)) = (plain_id(account), categories.as_array()) else {
            continue;
        };
        let mut seen = std::collections::HashSet::new();
        let mut pinned = std::collections::HashSet::new();
        let kept: Vec<Value> = categories
            .iter()
            .filter_map(|category| {
                let id = category.get("id")?.as_str()?;
                if id.is_empty() || id.len() > MAX_NAME || !seen.insert(id.to_owned()) {
                    return None;
                }
                let name: String = category
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_NAME)
                    .collect();
                // A DM is in one category only.
                let channels: Vec<String> = category
                    .get("channels")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|channel| plain_id(channel.as_str()?))
                    .filter(|channel| pinned.len() < MAX_PINNED && pinned.insert(*channel))
                    .map(|channel| channel.to_string())
                    .collect();
                let mut one = json!({
                    "id": id,
                    "name": name,
                    "channels": channels,
                    "collapsed": category.get("collapsed").and_then(Value::as_bool) == Some(true),
                });
                if let Some(color) = category
                    .get("color")
                    .and_then(Value::as_u64)
                    .filter(|color| *color <= 0xFF_FFFF)
                {
                    one["color"] = json!(color);
                }
                Some(one)
            })
            .take(MAX_CATEGORIES)
            .collect();
        if !kept.is_empty() {
            accounts.insert(account.clone(), Value::Array(kept));
        }
    }
    (!accounts.is_empty()).then_some(Value::Object(accounts))
}

/// Whether `url` is a picture an imported folder may show: one on the web, or one kept in the text itself. A path of
/// this computer or of a network share is not read from a file somebody else may have written.
fn icon_url(url: &str) -> bool {
    if url.chars().any(char::is_control) {
        return false;
    }
    if url.starts_with("data:image/") {
        return url.len() <= MAX_ICON_DATA;
    }
    url.len() <= MAX_ICON_URL
        && url::Url::parse(url)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
}

/// CustomFolderIcons' `folderIcons` (`Record<folderId, { url, size } | null>`, null after Unset), built again from
/// its two fields.
fn folder_icons(icons: &Value) -> Option<Value> {
    let mut kept = Map::new();
    let mut data = 0;
    for (folder, icon) in icons.as_object()? {
        if kept.len() == MAX_FOLDERS {
            break;
        }
        let (Some(_), Some(url)) = (
            plain_id(folder),
            icon.get("url").and_then(Value::as_str).map(str::trim),
        ) else {
            continue;
        };
        if !icon_url(url) {
            continue;
        }
        if url.starts_with("data:") {
            if data + url.len() > MAX_ALL_ICON_DATA {
                continue;
            }
            data += url.len();
        }
        let size = icon
            .get("size")
            .and_then(Value::as_f64)
            .unwrap_or(100.)
            .clamp(25., 200.)
            .round() as u32;
        kept.insert(folder.clone(), json!({ "url": url, "size": size }));
    }
    (!kept.is_empty()).then_some(Value::Object(kept))
}

fn import_ours(state: &mut State, file: &Value) -> Report {
    let theirs = State::from_value(file);
    let mut report = Report::default();
    state.master = theirs.master;
    for (id, entry) in theirs.plugins {
        apply(
            state,
            &mut report,
            &id,
            entry.enabled,
            Some(entry.favorite),
            entry.settings,
        );
    }
    report.ported.sort_unstable();
    report.kept.sort_unstable();
    report.built_in.sort_unstable();
    report.invalid.sort_unstable();
    report
}

/// A setting whose name says it holds a credential. `storage.json` never holds tokens, so such a setting is not read
/// from a backup, whatever plugin it belongs to.
fn credential_name(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    ["token", "password", "secret", "apikey", "api_key", "cookie"]
        .iter()
        .any(|word| key.contains(word))
}

fn apply(
    state: &mut State,
    report: &mut Report,
    id: &str,
    enabled: Option<bool>,
    favorite: Option<bool>,
    settings: Map<String, Value>,
) {
    let settings: Map<String, Value> = settings
        .into_iter()
        .filter(|(key, _)| !credential_name(key))
        .collect();
    let Some(def) = def(id) else {
        // Not ported: kept as the file has it.
        if enabled != Some(true) {
            report.kept_off += 1;
        } else if native::is_built_in(id) {
            report.built_in.push(id.to_owned());
        } else if !native::is_plumbing(id) {
            report.kept.push(id.to_owned());
        }
        state.plugins.insert(
            id.to_owned(),
            Entry {
                enabled,
                favorite: favorite.unwrap_or(false),
                settings,
            },
        );
        return;
    };
    report.ported.push(def.id);
    if enabled == Some(true) {
        report.turned_on += 1;
    }
    // A ported plugin keeps only what its settings can hold; other keys (settings this port does not have) are
    // kept too, unread, so nothing of the backup is lost.
    let has_profiles = def.id == "PlatformIndicators" && settings.contains_key("profiles");
    let mut kept = Map::new();
    for (raw_key, value) in settings {
        let key = if def.id == "PlatformIndicators" && raw_key == "badges" && !has_profiles {
            "profiles".to_owned()
        } else {
            raw_key
        };
        match def.setting(&key) {
            Some(setting) => match setting.normalize(&value) {
                Some(normal) => {
                    kept.insert(key, normal);
                }
                None => report.invalid.push(format!("{}.{key}", def.id)),
            },
            None => {
                kept.insert(key, value);
            }
        }
    }
    let entry = state.plugins.entry(def.id.to_owned()).or_default();
    if enabled.is_some() {
        entry.enabled = enabled;
    }
    if let Some(favorite) = favorite {
        entry.favorite = favorite;
    }
    entry.settings.extend(kept);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of an Equicord "Backup & Restore" file, with made-up values (a real backup holds account ids and
    /// other services' tokens).
    fn equicord_backup() -> Value {
        json!({
            "settings": {
                "autoUpdate": true,
                "enabledThemes": [],
                "themeLinks": [],
                "plugins": {
                    "ClearURLs": { "enabled": true },
                    "AlwaysTrust": { "enabled": false, "domain": true, "file": true },
                    "MessageClickActions": {
                        "enabled": true,
                        "doubleClickAction": "REPLY",
                        "doubleClickOthersAction": "SPIN",
                        "clickTimeout": 300,
                        "disableInDms": true
                    },
                    "BadgeAPI": { "enabled": true },
                    "SomethingNew": { "enabled": true, "level": 3, "authToken": "secret2", "apiKey": "secret3" }
                }
            },
            "quickCss": "",
            "dataStore": [["some-auth", { "token": "secret" }], ["VoiceStats_totals", { "7": 30 }]]
        })
    }

    #[test]
    fn an_equicord_backup_sets_the_ported_plugins_and_keeps_the_rest() {
        let mut state = State::default();
        let report = import(&mut state, &equicord_backup()).unwrap();
        assert_eq!(
            report.ported,
            vec!["AlwaysTrust", "ClearURLs", "MessageClickActions"]
        );
        assert_eq!(report.turned_on, 2);
        // BadgeAPI is a part of the mod: nobody misses it.
        assert_eq!(report.kept, vec!["SomethingNew"]);
        // SPIN is not an action of the original: the setting keeps its value and the import says so.
        assert_eq!(
            report.invalid,
            vec!["MessageClickActions.doubleClickOthersAction"]
        );
        assert_eq!(
            report.skipped,
            vec!["plugin data (logs and other services' logins)"]
        );
        // Only VoiceStats' totals come from the data store, and never the login next to them.
        assert_eq!(report.voice_totals, Some(json!({ "7": 30 })));
        assert!(state.is_on("ClearURLs"));
        assert!(!state.is_on("AlwaysTrust"));
        assert_eq!(
            state.value("MessageClickActions", "doubleClickAction"),
            json!("REPLY")
        );
        assert_eq!(
            state.value("MessageClickActions", "doubleClickOthersAction"),
            json!("REPLY")
        );
        assert_eq!(
            state.value("MessageClickActions", "disableInDms"),
            json!(true)
        );
        // Unported plugins and unknown keys stay as the file had them.
        assert_eq!(
            state.plugins["SomethingNew"].settings.get("level"),
            Some(&json!(3))
        );
        assert_eq!(
            state.plugins["MessageClickActions"]
                .settings
                .get("clickTimeout"),
            Some(&json!(300))
        );
        // Nothing of the data store is kept anywhere, nor a setting named like a credential.
        assert!(!state.to_value().to_string().contains("secret"));
        assert!(
            !state.plugins["SomethingNew"]
                .settings
                .contains_key("authToken")
        );
    }

    #[test]
    fn renamed_plugins_are_found_and_built_in_ones_are_not_missing() {
        let backup = json!({"plugins": {
            "BetterYouTubeEmbeds": {"enabled": true, "blockAds": false},
            "CustomCommands": {"enabled": true},
            "MessageTags": {"enabled": false},
            "ForceOwnerCrown": {"enabled": true},
            "NoTrack": {"enabled": false},
            "CommandsAPI": {"enabled": true},
            "ConsoleJanitor": {"enabled": true},
        }});
        let mut state = State::default();
        let report = import(&mut state, &backup).unwrap();
        assert!(state.enabled("FixYoutubeEmbeds"));
        assert_eq!(state.value("FixYoutubeEmbeds", "blockAds"), json!(false));
        // The file has the plugin under both names: the one that is ours counts.
        assert!(!state.enabled("MessageTags"));
        assert_eq!(report.built_in, vec!["ForceOwnerCrown"]);
        assert_eq!(report.kept, vec!["CustomCommands"]);
    }

    #[test]
    fn pinned_dms_and_folder_icons_come_along_checked() {
        let mut state = State::default();
        let report = import(
            &mut state,
            &json!({ "plugins": {
                "PinDMs": { "enabled": true, "pinOrder": 1, "userBasedCategoryList": {
                    "11": [
                        { "id": "a", "name": "Close\nones", "color": 255, "collapsed": true,
                          "channels": ["21", "22", "21", 23, "x"], "token": "made-up" },
                        { "id": "b", "name": "Work", "color": 99_999_999, "channels": ["22", "24"] },
                        { "id": "a", "name": "again", "channels": ["25"] },
                        { "name": "no id" },
                    ],
                    "12": [],
                    "me": [{ "id": "c", "name": "C", "channels": [] }],
                } },
                "CustomFolderIcons": { "enabled": true, "solidIcon": true, "folderIcons": {
                    "31": { "url": "https://example.com/a.png", "size": 150, "secret": "made-up" },
                    "32": null,
                    "33": { "url": "C:\\pictures\\a.png", "size": 100 },
                    "34": { "url": "\\\\server\\share\\a.png", "size": 100 },
                    "35": { "url": "data:image/png;base64,AAAA", "size": 900 },
                    "36": { "url": "file:///C:/a.png", "size": 100 },
                    "x": { "url": "https://example.com/b.png", "size": 100 },
                } },
                "EditUsers": { "enabled": true, "users": {
                    "41": { "username": "Boss", "avatarUrl": "C:\\pictures\\a.png", "tag": "", "flags": 1 },
                    "42": { "username": "" },
                } },
            } }),
        )
        .unwrap();
        assert_eq!(
            report.pinned_categories,
            Some(json!({ "11": [
                { "id": "a", "name": "Closeones", "color": 255, "collapsed": true, "channels": ["21", "22"] },
                { "id": "b", "name": "Work", "collapsed": false, "channels": ["24"] },
            ] }))
        );
        assert_eq!(
            report.folder_icons,
            Some(json!({
                "31": { "url": "https://example.com/a.png", "size": 150 },
                "35": { "url": "data:image/png;base64,AAAA", "size": 200 },
            }))
        );
        assert_eq!(
            report.edited_users,
            Some(json!({ "41": { "username": "Boss", "flags": 1 } }))
        );
        // The plugins' settings come as before, without a second copy of the data.
        assert_eq!(state.value("PinDMs", "pinOrder"), json!(1));
        let stored = state.to_value().to_string();
        assert!(!stored.contains("userBasedCategoryList") && !stored.contains("folderIcons"));
        assert!(!stored.contains("made-up"));
    }

    #[test]
    fn a_settings_only_export_is_read_too() {
        let backup = equicord_backup();
        let mut state = State::default();
        let report = import(&mut state, &backup["settings"]).unwrap();
        assert!(report.ported.contains(&"ClearURLs"));
        assert!(report.skipped.is_empty());
    }

    #[test]
    fn our_export_imports_back_to_the_same_state() {
        let mut state = State::default();
        import(&mut state, &equicord_backup()).unwrap();
        state.master = false;
        let file = export(&state);
        assert_eq!(file["format"], json!(FORMAT));
        let mut fresh = State::default();
        import(&mut fresh, &file).unwrap();
        assert_eq!(fresh, state);
    }

    #[test]
    fn other_files_are_refused() {
        let mut state = State::default();
        assert_eq!(
            import(&mut state, &json!({ "hello": 1 })),
            Err(ImportError::NotABackup)
        );
        assert_eq!(
            import(&mut state, &json!({ "format": FORMAT, "version": 99 })),
            Err(ImportError::NewerVersion(99))
        );
        assert_eq!(state, State::default());
    }

    #[test]
    fn plugins_the_file_leaves_out_are_untouched() {
        let mut state = State::default();
        state.set_enabled("NoTypingAnimation", true);
        import(&mut state, &equicord_backup()).unwrap();
        assert!(state.is_on("NoTypingAnimation"));
    }

    #[test]
    fn platform_indicators_migrates_legacy_badges_key_to_profiles() {
        let mut state = State::default();
        let legacy = json!({
            "plugins": {
                "PlatformIndicators": { "enabled": true, "badges": false }
            }
        });
        let report = import(&mut state, &legacy).unwrap();
        assert!(report.ported.contains(&"PlatformIndicators"));
        assert!(state.is_on("PlatformIndicators"));
        assert_eq!(state.value("PlatformIndicators", "profiles"), json!(false));

        let both = json!({
            "plugins": {
                "PlatformIndicators": { "enabled": true, "badges": false, "profiles": true }
            }
        });
        import(&mut state, &both).unwrap();
        assert_eq!(state.value("PlatformIndicators", "profiles"), json!(true));
    }

    #[test]
    fn equicord_is_favorite_imports_cleanly_without_leaking_into_settings() {
        let mut state = State::default();
        let backup = json!({
            "plugins": {
                "ClearURLs": { "enabled": true, "isFavorite": true },
                "SomethingNew": { "enabled": false, "isFavorite": true }
            }
        });
        import(&mut state, &backup).unwrap();
        assert!(state.favorite("ClearURLs"));
        assert!(!state.plugins["ClearURLs"].settings.contains_key("isFavorite"));
        assert!(state.plugins["SomethingNew"].favorite);
        assert!(!state.plugins["SomethingNew"].settings.contains_key("isFavorite"));
    }
}
