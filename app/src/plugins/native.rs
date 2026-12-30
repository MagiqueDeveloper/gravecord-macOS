//! The names of Equicord and Vencord plugins that have no entry of their own here: renamed ones, ones whose feature
//! the app has by itself, and the plumbing of the client mod. A backup and the plugin search ask for them by name.

use super::registry::def;

/// A plugin's id here and the other names it goes by upstream (`migratePluginSettings`).
const OTHER_NAMES: &[(&str, &[&str])] = &[
    ("BetterForwards", &["ForwardAnywhere"]),
    ("BetterQuickReact", &["MoreQuickReactions"]),
    ("ExpressionCloner", &["ExpressionManager", "EmoteCloner"]),
    ("FavoriteAnything", &["FavouriteAnything"]),
    ("FixYoutubeEmbeds", &["BetterYouTubeEmbeds"]),
    ("ILoveSpam", &["IloveSpam", "iLoveSpam"]),
    ("MessageTags", &["CustomCommands"]),
    ("TenorGifSearch", &["GifProviderSwitcher"]),
];

/// What the app does without a plugin, by the plugin's name, with how it does it.
const BUILT_IN: &[(&str, &str)] = &[
    (
        "AlwaysExpandRoles",
        "profiles always show every role a member has",
    ),
    (
        "BetterSettings",
        "settings open at once, with nothing to load",
    ),
    ("BlockKrisp", "gravecord has no Krisp module"),
    (
        "DirectFileDownload",
        "Download saves a file straight to your Downloads folder",
    ),
    (
        "ForceOwnerCrown",
        "the member list shows the owner's crown in servers of any size",
    ),
    (
        "MiddleClickTweaks",
        "a middle click never pastes and never opens a link",
    ),
    (
        "NoMaskedUrlPaste",
        "a link pasted over selected text replaces it",
    ),
    ("NoMiddleClickPaste", "a middle click never pastes"),
    (
        "NormalizeMessageLinks",
        "copied message links are always discord.com links",
    ),
    ("NoTrack", "gravecord sends no analytics by itself"),
    (
        "PermissionFreeWill",
        "channel permissions save without the lockout warnings",
    ),
    (
        "ThemeLibrary",
        "the Themes page finds and installs themes",
    ),
    (
        "YoutubeAdblock",
        "FixYoutubeEmbeds has a Block Ads setting",
    ),
];

/// Parts of the client mod itself, its developer tools and fixes for the web client: nothing a user could miss.
const PLUMBING: &[&str] = &[
    "ConcatenatedComponentExtractor",
    "ConcatenatedModules",
    "ConsoleJanitor",
    "ConsoleShortcuts",
    "CrashHandler",
    "DevCompanion",
    "DisableDeepLinks",
    "ElementHighlighter",
    "EquicordHelper",
    "F8Break",
    "FixDiscordCss",
    "IconViewer",
    "NoDevtoolsWarning",
    "ReactErrorDecoder",
    "Settings",
    "SupportHelper",
    "ThemeAttributes",
    "UserpluginInstaller",
    "VCSupport",
    "VesktopPatches",
    "WebContextMenus",
    "WebKeybinds",
    "WebPWA",
    "WebRichPresence",
    "WebScreenShare",
    "WebScreenShareFixes",
    "WebpackTarball",
];

/// The id here of a plugin another client knows as `name`, when that is not the id itself.
pub(super) fn renamed(name: &str) -> Option<&'static str> {
    if def(name).is_some() {
        return None;
    }
    OTHER_NAMES
        .iter()
        .find(|(_, names)| names.contains(&name))
        .map(|(id, _)| *id)
}

/// The other names of a plugin, for the search.
pub(crate) fn other_names(id: &str) -> &'static [&'static str] {
    OTHER_NAMES
        .iter()
        .find(|(known, _)| *known == id)
        .map_or(&[], |(_, names)| *names)
}

/// Whether the app does what the plugin `name` does without one.
pub(super) fn is_built_in(name: &str) -> bool {
    BUILT_IN.iter().any(|(known, _)| *known == name)
}

/// Whether `name` is a part of the client mod that means nothing outside it.
pub(super) fn is_plumbing(name: &str) -> bool {
    name.ends_with("API") || PLUMBING.contains(&name)
}

/// The built-in features whose plugin's name matches a search, with how the app does it.
pub(crate) fn built_in_like(query: &str) -> Vec<(&'static str, &'static str)> {
    let query: String = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if query.len() < 3 {
        return Vec::new();
    }
    BUILT_IN
        .iter()
        .filter(|(name, _)| name.to_lowercase().contains(&query))
        .copied()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_in_one_list_only() {
        for (id, names) in OTHER_NAMES {
            assert!(def(id).is_some(), "{id} is not a plugin here");
            for name in *names {
                assert!(def(name).is_none(), "{name} has its own entry");
                assert_eq!(renamed(name), Some(*id));
            }
            assert_eq!(renamed(id), None);
        }
        for name in BUILT_IN.iter().map(|(name, _)| name).chain(PLUMBING) {
            assert!(def(name).is_none(), "{name} has its own entry");
            assert_eq!(renamed(name), None);
        }
        assert!(BUILT_IN.iter().all(|(name, _)| !is_plumbing(name)));
    }

    #[test]
    fn the_search_finds_built_in_features_by_name() {
        let found = |query| -> Vec<&str> {
            built_in_like(query)
                .into_iter()
                .map(|(name, _)| name)
                .collect()
        };
        assert_eq!(found("force owner crown"), ["ForceOwnerCrown"]);
        assert_eq!(found("NoTrack"), ["NoTrack"]);
        assert!(found("no").is_empty());
        assert!(found("MessageLogger").is_empty());
    }
}
