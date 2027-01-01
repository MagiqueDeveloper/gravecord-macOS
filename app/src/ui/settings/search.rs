//! The settings sidebar search (module 276530 `te`, matching in module 122088 `E`).
//!
//! A node matches when the lower-cased query is a subsequence (module 91871) of its lower-cased title or of any string
//! its `useSearchTerms` returns. A match keeps the node, everything under it and the nodes above it; a sidebar item
//! stays listed while anything inside its panel matches. Descriptions and option labels are not searched.

use gpui::AppContext as _;

use super::Page;
use super::model::Node;
use super::pages;
use super::search_terms::TERMS;

/// Module 91871: every character of `query` appears in `text` in order.
pub(in crate::ui) fn fuzzy(query: &str, text: &str) -> bool {
    let mut rest = text.chars();
    query
        .chars()
        .all(|wanted| rest.any(|found| found == wanted))
}

/// A title matches as it is drawn, and by its English words too: they are what guides and other people name.
fn matches_any(query: &str, titles: &[&str]) -> bool {
    titles.iter().any(|title| {
        let drawn = dc_intl::tr(title);
        fuzzy(query, &title.to_lowercase())
            || (drawn != *title && fuzzy(query, &drawn.to_lowercase()))
    })
}

/// The captured Account page is drawn by hand, so its titles are listed here (`account_page`, `account_panels`).
const ACCOUNT_TITLES: &[&str] = &[
    "Account Info",
    "Username",
    "Email",
    "Phone Number",
    "Password & Security",
    "Password",
    "Multi-Factor Authentication",
    "Logged-in Devices",
    "Age Group",
    "Account Standing",
    "Account Status",
    "Family Center",
    "Set up Family Center",
    "Account Removal",
    "Disable your account",
    "Close your account",
];

/// The Clips page is drawn by hand, so its titles are listed here (`clips_page`).
const CLIPS_TITLES: &[&str] = &[
    "Clipping",
    "Enable Clipping",
    "Clipping Keybind",
    "Record clips without streaming",
    "Record my microphone",
    "Auto Clipping",
    // "Save clips with your voice", by its phrase: "voice" keeps the pages the official search keeps.
    "Gravecord, clip that",
    "Capture Settings",
    "Clip Length",
    "Clip Frame Rate",
    "Clip Resolution",
    "Clip Quality",
    "Enable Reminders",
    "Storage",
    "Storage Location",
];

/// The Gravecord page and its nested Report a Bug page are drawn by hand, so their search terms live here.
const GRAVECORD_TITLES: &[&str] = &[
    "Gravecord",
    "Updates",
    "Check for Updates",
    "Restart to Update",
    "Update channel",
    "Stable",
    "Nightly",
    "New in this version",
    "All releases",
    "Memory in use",
    "Memory",
    "Status ring around avatars",
    "Report a Bug",
    "Save Report",
    "Keep a log",
    "Open Log Folder",
    "Version",
    "Logs",
    "Gravecord server",
];

/// The Plugins page and its nested Backup & Restore page are drawn by hand, so their search terms live here.
const PLUGINS_TITLES: &[&str] = &[
    "Plugins",
    "Enable plugins",
    "Backup & Restore",
    "Import",
    "Export",
];

fn terms_of(key: &str) -> &'static [&'static str] {
    if let Some(terms) = super::typing_indicator::search_terms(key) {
        return terms;
    }
    if let Some(terms) = super::emoji_style::search_terms(key) {
        return terms;
    }
    if key == crate::ui::game_time::SETTING {
        return crate::ui::game_time::TERMS;
    }
    TERMS
        .iter()
        .find(|(known, _)| *known == key)
        .map_or(&[], |(_, terms)| *terms)
}

pub(super) fn node_matches(node: &Node, query: &str) -> bool {
    if !super::voice::row_supported(node.key()) {
        return false;
    }
    let mut titles: Vec<&str> = Vec::new();
    let children: &[Node] = match node {
        Node::Category {
            title,
            group,
            legend,
            children,
            ..
        } => {
            titles.extend(title.iter().chain(group).chain(legend));
            children
        }
        Node::Accordion {
            label, children, ..
        } => {
            titles.push(label);
            children
        }
        Node::Switch { label, .. }
        | Node::Slider { label, .. }
        | Node::Radio { label, .. }
        | Node::Select { label, .. }
        | Node::Control { label, .. } => {
            titles.push(label);
            &[]
        }
        _ => &[],
    };
    matches_any(query, &titles)
        || matches_any(query, terms_of(node.key()))
        || children.iter().any(|child| node_matches(child, query))
}

/// Whether the sidebar item of `page`, titled `label`, survives a search for `query`.
pub(super) fn page_matches(page: Page, label: &str, query: &str) -> bool {
    if query.is_empty() || fuzzy(query, &label.to_lowercase()) {
        return true;
    }
    if page == Page::Account {
        return matches_any(query, ACCOUNT_TITLES);
    }
    if page == Page::Clips {
        return matches_any(query, CLIPS_TITLES);
    }
    if page == Page::Gravecord {
        return matches_any(query, GRAVECORD_TITLES);
    }
    if page == Page::Plugins {
        return matches_any(query, PLUGINS_TITLES);
    }
    pages::nodes(page)
        .iter()
        .any(|node| node_matches(node, query))
}

/// The text style of a settings input (`input_0PLWhS`: 16px on a 20px line, `--input-placeholder-text-default`).
pub(super) fn field_style() -> crate::editor::EditorStyle {
    let mut style = crate::ui::editor_style();
    style.line_height = 20.;
    style.placeholder = "--input-placeholder-text-default".into();
    style
}

impl crate::ui::Root {
    /// The search box exists from the time settings open (module 276530 `te`).
    pub(super) fn settings_search_ready(&mut self, cx: &mut gpui::Context<Self>) {
        if self.settings_extra.search.is_some() {
            return;
        }
        let editor = cx.new(|cx| {
            let mut editor = crate::editor::Editor::search(field_style(), cx);
            editor.set_keeps_text(true);
            editor.set_placeholder_message("Search");
            editor
        });
        self.settings_extra.search_sub = Some(
            cx.subscribe(&editor, |_, _, _: &crate::editor::EditorEvent, cx| {
                cx.notify()
            }),
        );
        self.settings_extra.search = Some(editor);
    }

    /// The query as the bundle matches it: the typed text, lower-cased (`E`, module 122088).
    pub(super) fn settings_query(&self, cx: &gpui::App) -> String {
        self.settings_extra
            .search
            .as_ref()
            .map(|editor| editor.read(cx).text().to_lowercase())
            .unwrap_or_default()
    }

    /// Escape clears the search field, then exits a nested subpage, before it closes Settings.
    pub(in crate::ui) fn settings_escape(&mut self, cx: &mut gpui::Context<Self>) {
        let typed = self.settings_query(cx);
        match self.settings_extra.search.clone() {
            Some(editor) if !typed.is_empty() => {
                editor.update(cx, |editor, _| editor.set_text(""));
                cx.notify();
            }
            _ if self.settings_extra.subpage.is_some() => {
                self.settings_subpage_back(cx);
            }
            _ => self.close_settings(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsequence_like_the_bundle() {
        assert!(fuzzy("vce", "voice"));
        assert!(!fuzzy("ecv", "voice"));
        assert!(fuzzy("", "anything"));
    }

    /// `search-voice-darker-cozy@1.png`: the pages the official sidebar keeps for "voice".
    #[test]
    fn voice_keeps_the_captured_pages() {
        let kept: Vec<&str> = super::super::SECTIONS
            .iter()
            .flat_map(|(_, entries)| entries.iter())
            .filter(|entry| page_matches(entry.page, entry.label, "voice"))
            .map(|entry| entry.label)
            .collect();
        assert_eq!(
            kept,
            [
                "Data & Privacy",
                "Notifications",
                "Voice & Video",
                "Appearance",
                "Accessibility",
                "System",
                "Activity Privacy",
                "Game Overlay",
            ]
        );
    }

    #[test]
    fn voice_search_only_offers_supported_input_processing() {
        let matches = |query| page_matches(Page::VoiceVideo, "Voice & Video", query);
        assert_eq!(
            matches("bypass system audio input processing"),
            cfg!(windows)
        );
        assert!(matches("advanced voice activity"));
    }

    #[test]
    fn the_game_time_switch_is_found_by_its_title_and_by_what_it_is_for() {
        let switch = pages::nodes(Page::ActivityPrivacy)
            .iter()
            .find_map(|node| match node {
                Node::Category { children, .. } => children
                    .iter()
                    .find(|child| child.key() == crate::ui::game_time::SETTING),
                _ => None,
            })
            .unwrap();
        assert!(matches!(switch, Node::Switch { on: false, .. }));
        for query in ["report game time", "game streaks", "recent activity"] {
            assert!(node_matches(switch, query), "{query}");
            assert!(
                page_matches(Page::ActivityPrivacy, "Activity Privacy", query),
                "{query}"
            );
        }
    }

    #[test]
    fn zzzz_keeps_nothing() {
        let any = super::super::SECTIONS
            .iter()
            .flat_map(|(_, entries)| entries.iter())
            .any(|entry| page_matches(entry.page, entry.label, "zzzz"));
        assert!(!any);
    }

    #[test]
    fn record_clips_without_streaming_finds_clips_page() {
        assert!(page_matches(
            Page::Clips,
            "Clips",
            "record clips without streaming"
        ));
        assert!(page_matches(Page::Clips, "Clips", "without streaming"));
        assert!(!page_matches(
            Page::Gravecord,
            "Gravecord",
            "record clips without streaming"
        ));
    }

    #[test]
    fn the_voice_commands_phrase_finds_clips_page() {
        assert!(page_matches(Page::Clips, "Clips", "clip that"));
        assert!(!page_matches(Page::Clips, "Clips", "voice"));
    }

    #[test]
    fn record_my_microphone_finds_clips_page() {
        assert!(page_matches(Page::Clips, "Clips", "record my microphone"));
        assert!(page_matches(Page::Clips, "Clips", "microphone"));
        assert!(!page_matches(Page::Gravecord, "Gravecord", "record my microphone"));
    }

    #[test]
    fn gravecord_and_plugins_search_finds_moved_pages() {
        for query in ["updates", "report a bug", "nightly", "logs", "memory", "status ring"] {
            assert!(
                page_matches(Page::Gravecord, "Gravecord", query),
                "expected Gravecord to match {query:?}"
            );
        }
        assert!(page_matches(Page::Plugins, "Plugins", "backup & restore"));
        assert!(!page_matches(
            Page::Gravecord,
            "Gravecord",
            "backup & restore"
        ));
    }
}
