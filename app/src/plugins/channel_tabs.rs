//! ChannelTabs (`src/equicordplugins/channelTabs/...`, GPL-3.0-or-later):
//! browser-like channel tabs, rapid navigation throttling, keybind matching, and bookmark folders.

use dc_state::Id;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PersistedTab {
    pub guild_id: Option<Id>,
    pub channel_id: Id,
    pub pinned: bool,
    pub compact: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Bookmark {
    pub channel_id: Id,
    pub guild_id: Option<Id>,
    pub name: String,
    pub notify_dot: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BookmarkFolder {
    pub id: u64,
    pub name: String,
    pub color: String,
    pub collapsed: bool,
    pub items: Vec<Bookmark>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum BookmarkNode {
    Single(Bookmark),
    Folder(BookmarkFolder),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedTabsData {
    pub tabs: Vec<PersistedTab>,
    pub preset_tabs: Vec<PersistedTab>,
    pub bookmarks: Vec<BookmarkNode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartupMode {
    Nothing,
    Remember,
    Preset,
}

impl StartupMode {
    pub(crate) fn parse(raw: &str) -> Self {
        match raw {
            "remember" => Self::Remember,
            "preset" => Self::Preset,
            _ => Self::Nothing,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabBarPosition {
    Top,
    Bottom,
}

impl TabBarPosition {
    pub(crate) fn parse(raw: &str) -> Self {
        match raw {
            "bottom" => Self::Bottom,
            _ => Self::Top,
        }
    }
}

pub(crate) fn should_replace_current_tab(
    enable_rapid_navigation: bool,
    now_ms: u64,
    last_nav_ms: u64,
    threshold_secs: f64,
) -> bool {
    if !enable_rapid_navigation || last_nav_ms == 0 || now_ms < last_nav_ms {
        return false;
    }
    let threshold_ms = (threshold_secs.clamp(0.5, 60.0) * 1000.0) as u64;
    now_ms - last_nav_ms <= threshold_ms
}

fn matches_keybind_for(
    is_macos: bool,
    (control, shift, alt, platform): (bool, bool, bool, bool),
    key: &str,
    binding: &str,
) -> bool {
    let trimmed = binding.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut want_ctrl = false;
    let mut want_shift = false;
    let mut want_alt = false;
    let mut want_meta = false;
    let mut target_key: Option<String> = None;
    for part in trimmed.split('+').map(|s| s.trim().to_ascii_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" => want_ctrl = true,
            "mod" => {
                if is_macos {
                    want_meta = true;
                } else {
                    want_ctrl = true;
                }
            }
            "shift" => want_shift = true,
            "alt" | "option" | "opt" => want_alt = true,
            "meta" | "cmd" | "command" | "win" | "super" => want_meta = true,
            other => target_key = Some(other.to_owned()),
        }
    }
    let Some(expected) = target_key else {
        return false;
    };
    let primary_ok = if is_macos && want_ctrl && !want_meta {
        // Default ChannelTabs binds are persisted as `"CTRL+..."` (`CTRL+W`, `CTRL+T`, `CTRL+TAB`).
        // On macOS accept either Command or Control (not both) so `Cmd+W`/`Cmd+T` and `Ctrl+Tab` work
        // while explicit `CMD+...`/`META+...` binds strictly require Command.
        control ^ platform
    } else {
        control == want_ctrl && platform == want_meta
    };
    primary_ok && shift == want_shift && alt == want_alt && key.to_ascii_lowercase() == expected
}

/// Checks if a key event matches a ChannelTabs binding string like `"CTRL+SHIFT+TAB"`.
pub(crate) fn matches_keybind(
    control: bool,
    shift: bool,
    alt: bool,
    platform: bool,
    key: &str,
    binding: &str,
) -> bool {
    matches_keybind_for(
        cfg!(target_os = "macos"),
        (control, shift, alt, platform),
        key,
        binding,
    )
}

/// Parses an account bookmark array stored as JSON text (`storage.json`).
pub(crate) fn parse_saved_data(val: &Value) -> SavedTabsData {
    serde_json::from_value(val.clone()).unwrap_or_default()
}

pub(crate) fn toggle_bookmark_channel(
    nodes: &mut Vec<BookmarkNode>,
    channel_id: Id,
    guild_id: Option<Id>,
    name: String,
) -> bool {
    if let Some(pos) = nodes
        .iter()
        .position(|n| matches!(n, BookmarkNode::Single(b) if b.channel_id == channel_id))
    {
        nodes.remove(pos);
        return false;
    }
    for node in nodes.iter_mut() {
        if let BookmarkNode::Folder(folder) = node
            && let Some(pos) = folder.items.iter().position(|b| b.channel_id == channel_id)
        {
            folder.items.remove(pos);
            return false;
        }
    }
    nodes.push(BookmarkNode::Single(Bookmark {
        channel_id,
        guild_id,
        name,
        notify_dot: true,
    }));
    true
}

pub(crate) fn is_bookmarked(nodes: &[BookmarkNode], channel_id: Id) -> bool {
    nodes.iter().any(|n| match n {
        BookmarkNode::Single(b) => b.channel_id == channel_id,
        BookmarkNode::Folder(f) => f.items.iter().any(|b| b.channel_id == channel_id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rapid_navigation_and_bookmarks_behave_as_expected() {
        assert!(!should_replace_current_tab(false, 5000, 4500, 3.0));
        assert!(should_replace_current_tab(true, 5000, 4000, 3.0));
        assert!(!should_replace_current_tab(true, 8500, 4000, 3.0));

        let mut nodes = Vec::new();
        assert!(toggle_bookmark_channel(
            &mut nodes,
            42,
            Some(7),
            "general".to_owned()
        ));
        assert!(is_bookmarked(&nodes, 42));
        assert!(!toggle_bookmark_channel(
            &mut nodes,
            42,
            Some(7),
            "general".to_owned()
        ));
        assert!(!is_bookmarked(&nodes, 42));
    }

    #[test]
    fn keybind_matching_parses_modifiers() {
        assert!(matches_keybind(
            true,
            true,
            false,
            false,
            "tab",
            "CTRL+SHIFT+TAB"
        ));
        assert!(!matches_keybind(
            true, true, false, false, "tab", "CTRL+TAB"
        ));
        // Explicit CMD/META binds match platform (`Cmd`) on macOS and never Control.
        assert!(matches_keybind_for(
            true,
            (false, false, false, true),
            "w",
            "CMD+W"
        ));
        assert!(!matches_keybind_for(
            true,
            (true, false, false, false),
            "w",
            "CMD+W"
        ));
        assert!(matches_keybind_for(
            true,
            (false, false, false, true),
            "t",
            "META+T"
        ));
        // Default CTRL+W matches Cmd+W on macOS and strictly Ctrl+W off macOS.
        assert!(matches_keybind_for(
            true,
            (false, false, false, true),
            "w",
            "CTRL+W"
        ));
        assert!(!matches_keybind_for(
            false,
            (false, false, false, true),
            "w",
            "CTRL+W"
        ));
        assert!(matches_keybind_for(
            true,
            (false, false, false, true),
            "w",
            "MOD+W"
        ));
        assert!(matches_keybind_for(
            false,
            (true, false, false, false),
            "w",
            "MOD+W"
        ));
    }
}
