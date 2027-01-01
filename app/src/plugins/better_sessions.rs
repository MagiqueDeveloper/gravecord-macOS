//! BetterSessions (`src/plugins/betterSessions/index.tsx`, GPL-3.0-or-later):
//! what a session is called and drawn with, the names kept for them, and which ones are new.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedSession {
    pub name: String,
    pub is_new: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SessionStoreData {
    #[serde(default)]
    pub by_account: BTreeMap<String, BTreeMap<String, SavedSession>>,
}

/// `getDefaultName` from `betterSessions/utils.ts`: `"<os> · <platform>"`.
pub(crate) fn default_session_name(os: &str, platform: &str) -> String {
    let os = os.trim();
    let platform = platform.trim();
    match (os.is_empty(), platform.is_empty()) {
        (true, true) => dc_intl::tr("Unknown Device").to_owned(),
        (false, true) => os.to_owned(),
        (true, false) => platform.to_owned(),
        (false, false) => format!("{os} \u{b7} {platform}"),
    }
}

pub(crate) fn display_session_name(custom_name: Option<&str>, os: &str, platform: &str) -> String {
    if let Some(custom) = custom_name.map(str::trim).filter(|s| !s.is_empty()) {
        format!("{custom}*")
    } else {
        default_session_name(os, platform)
    }
}

/// Platform badge color matching `GetOsColor`.
pub(crate) fn os_accent_rgb(os: &str) -> Option<u32> {
    match os {
        "Windows Mobile" | "Windows" => Some(0x0055_a6ef),
        "Linux" => Some(0x00cd_cd31),
        "Android" => Some(0x007b_c958),
        "Mac OS X" | "iOS" => None,
        "Horizon OS" => Some(0x0000_81fb),
        _ => Some(0x00f3_799a),
    }
}

/// `GetPlatformIcon`: the badge on the device's tile.
pub(crate) fn platform_icon(platform: &str) -> &'static str {
    match platform {
        "Discord Android" | "Discord iOS" | "Discord Client" | "Discord VR" => "plugin_bs_discord",
        "Android Chrome" | "Chrome iOS" | "Chrome" => "plugin_bs_chrome",
        "Edge" => "plugin_bs_edge",
        "Firefox" => "plugin_bs_firefox",
        "Internet Explorer" => "plugin_bs_ie",
        "Opera Mini" | "Opera" => "plugin_bs_opera",
        "Mobile Safari" | "Safari" => "plugin_bs_safari",
        "BlackBerry" | "Facebook Mobile" | "Android Mobile" => "safety_phone",
        _ => "plugin_bs_unknown",
    }
}

/// `checkNewSessions`: the hashes not known yet are kept as new and returned. The sessions of the very first check are
/// kept without a word.
pub(crate) fn note_new_sessions(
    known: &mut BTreeMap<String, SavedSession>,
    hashes: &[String],
) -> Vec<String> {
    let first = known.is_empty();
    let mut found = Vec::new();
    for hash in hashes.iter().filter(|hash| !hash.is_empty()) {
        if known.contains_key(hash) {
            continue;
        }
        known.insert(
            hash.clone(),
            SavedSession {
                name: String::new(),
                is_new: !first,
            },
        );
        if !first {
            found.push(hash.clone());
        }
    }
    found
}

/// `USER_SETTINGS_ACCOUNT_RESET_AND_CLOSE_FORM`: the listed sessions are known, those gone are forgotten and none is
/// new any more. An empty list forgets nothing.
pub(crate) fn sessions_seen(known: &mut BTreeMap<String, SavedSession>, hashes: &[String]) {
    for hash in hashes.iter().filter(|hash| !hash.is_empty()) {
        known.entry(hash.clone()).or_default();
    }
    if !hashes.is_empty() {
        known.retain(|hash, _| hashes.contains(hash));
    }
    for session in known.values_mut() {
        session.is_new = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_custom_name_gets_an_asterisk() {
        assert_eq!(
            display_session_name(Some("Work Laptop"), "Windows", "Discord Client"),
            "Work Laptop*"
        );
        assert_eq!(
            display_session_name(None, "Linux", "Chrome"),
            "Linux \u{b7} Chrome"
        );
    }

    #[test]
    fn a_session_is_new_until_the_settings_close() {
        let hashes = |list: &[&str]| list.iter().map(|hash| hash.to_string()).collect::<Vec<_>>();
        let mut known = BTreeMap::new();
        assert!(note_new_sessions(&mut known, &hashes(&["h1"])).is_empty());
        assert_eq!(
            note_new_sessions(&mut known, &hashes(&["h1", "h2"])),
            ["h2"]
        );
        assert!(known["h2"].is_new);
        assert!(note_new_sessions(&mut known, &hashes(&["h1", "h2"])).is_empty());
        assert!(known["h2"].is_new);
        sessions_seen(&mut known, &[]);
        assert_eq!(known.len(), 2);
        assert!(!known["h2"].is_new);
        sessions_seen(&mut known, &hashes(&["h2", "h3"]));
        assert_eq!(known.keys().collect::<Vec<_>>(), ["h2", "h3"]);
        assert!(!known["h3"].is_new);
    }
}
