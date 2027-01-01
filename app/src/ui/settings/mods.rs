//! The Plugins page and its nested Backup & Restore page, in the Gravecord group of the settings sidebar. Not part of
//! the pinned client, so there is no capture to match: the pages are built from the settings layer's own pieces
//! (headings, rows, switches, radio dots, buttons, tokens) so they read as part of it. The plugins are in
//! `crate::plugins`.

use super::client_theme::solid;
use super::{ButtonKind, button, color, divider, mask_icon, render};
use crate::plugins::{self, Def, Kind, ListField, ListFieldKind, Origin, PluginTag, Report};
use crate::ui::{Root, motion, scrollbar};
use gpui::{
    AnyElement, Context, FontWeight, ListAlignment, ListOffset, ListState, ScrollHandle,
    SharedString, div, list, prelude::*, px,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::OnceLock;

type ListFieldEntry = (gpui::Entity<crate::editor::Editor>, gpui::Subscription);
type ListFieldKey = (&'static str, &'static str, usize, &'static str);
type ListFieldMap = HashMap<ListFieldKey, ListFieldEntry>;

/// Typical height of a collapsed plugin card plus its 8 px vertical gap, used to compute the virtualized scrollbar
/// range across all cards without laying out off-screen cards.
const CARD_HEIGHT_HINT: f32 = 128.;

/// Threshold at or under which filtered search results are measured exactly so short lists hide their scrollbar.
const MEASURE_ALL_LIMIT: usize = 12;

const FIRST_SEEN_STORAGE_KEY: &str = "plugin-first-seen";
const NEW_PLUGIN_WINDOW_SECS: u64 = 60 * 60 * 24 * 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum StatusFilter {
    #[default]
    All,
    Favorites,
    Enabled,
    Disabled,
    New,
    Vencord,
    Equicord,
}

impl StatusFilter {
    const ALL: &'static [Self] = &[
        Self::All,
        Self::Favorites,
        Self::Enabled,
        Self::Disabled,
        Self::New,
        Self::Vencord,
        Self::Equicord,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => dc_intl::tr("Show All"),
            Self::Favorites => "Show Favorites",
            Self::Enabled => "Show Enabled",
            Self::Disabled => "Show Disabled",
            Self::New => "Show New",
            Self::Vencord => "Show Vencord",
            Self::Equicord => "Show Equicord",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FilterDropdown {
    Status,
    Tags,
}

fn compute_new_plugins(
    ids: &[&str],
    stored: Option<&BTreeMap<String, u64>>,
    now_secs: u64,
) -> (BTreeMap<String, u64>, HashSet<String>) {
    let mut timestamps = BTreeMap::new();
    let Some(prev) = stored else {
        for &id in ids {
            timestamps.insert(id.to_owned(), now_secs);
        }
        return (timestamps, HashSet::new());
    };
    let mut new_set = HashSet::new();
    for &id in ids {
        let seen_at = prev.get(id).copied().unwrap_or(now_secs);
        timestamps.insert(id.to_owned(), seen_at);
        if seen_at.saturating_add(NEW_PLUGIN_WINDOW_SECS) > now_secs {
            new_set.insert(id.to_owned());
        }
    }
    if new_set.len() == ids.len() {
        new_set.clear();
    }
    (timestamps, new_set)
}

fn built_in_new_plugins() -> &'static HashSet<String> {
    static CACHE: OnceLock<HashSet<String>> = OnceLock::new();
    CACHE.get_or_init(|| {
        if cfg!(test) || crate::storage::is_capture_run() {
            return HashSet::new();
        }
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let ids: Vec<&str> = plugins::DEFS.iter().map(|def| def.id).collect();
        let stored = crate::storage::get(FIRST_SEEN_STORAGE_KEY)
            .and_then(|v| serde_json::from_value::<BTreeMap<String, u64>>(v).ok());
        let (timestamps, new_set) = compute_new_plugins(&ids, stored.as_ref(), now_secs);
        if stored.as_ref() != Some(&timestamps)
            && let Ok(val) = serde_json::to_value(&timestamps)
        {
            crate::storage::set(FIRST_SEEN_STORAGE_KEY, val);
        }
        new_set
    })
}

fn is_plugin_new(id: &str) -> bool {
    super::super::plugin_hooks::new_plugins_manager::is_plugin_new(id)
        || built_in_new_plugins().contains(id)
}

/// Estimated heights for each item in the virtualized Plugins list: item 0 is the top margin + Enable plugins row +
/// Backup & Restore row + divider + search box + filter dropdowns, items `1..=shown.len()` are plugin cards (last card
/// includes 65 px padding).
fn plugin_item_heights(
    shown: &[&'static Def],
    expanded: &HashSet<&'static str>,
    has_selected_tags: bool,
) -> Vec<f32> {
    let header_h = 64.
        + 56.
        + 12.
        + 64.
        + 41.
        + 40.
        + 8.
        + 40.
        + if has_selected_tags { 34. } else { 0. }
        + 24.;
    let mut heights = Vec::with_capacity(1 + shown.len().max(1));
    heights.push(header_h);
    if shown.is_empty() {
        heights.push(90.);
        return heights;
    }
    for (idx, def) in shown.iter().enumerate() {
        let mut h = CARD_HEIGHT_HINT;
        if expanded.contains(def.id) {
            h += 24. + def.settings.len().max(1) as f32 * 76.;
        }
        if idx + 1 == shown.len() {
            h += 57.;
        }
        heights.push(h);
    }
    heights
}

/// The pages' own state, kept while settings is open.
#[derive(Default)]
pub(in crate::ui) struct State {
    /// The Plugins page's search box.
    search: Option<gpui::Entity<crate::editor::Editor>>,
    search_sub: Option<gpui::Subscription>,
    /// The searchable tag filter input inside "Filter by Tags".
    tag_search: Option<gpui::Entity<crate::editor::Editor>>,
    tag_search_sub: Option<gpui::Subscription>,
    status: StatusFilter,
    selected_tags: Vec<PluginTag>,
    open_filter: Option<FilterDropdown>,
    tag_list_scroll: ScrollHandle,
    /// Virtualized list state for the Plugins page so only visible cards are built, laid out, and painted.
    list: Option<ListState>,
    /// Cached filtered plugin list for the current filters.
    cached_query: String,
    cached_status: StatusFilter,
    cached_tags: Vec<PluginTag>,
    cached_shown: Vec<&'static Def>,
    cached_rev: u64,
    /// Plugins whose settings are unfolded.
    expanded: HashSet<&'static str>,
    /// The text settings' boxes, by plugin and key, made when their plugin unfolds.
    fields: HashMap<(&'static str, &'static str), gpui::Entity<crate::editor::Editor>>,
    field_subs: Vec<gpui::Subscription>,
    /// Text boxes inside `Kind::List` row editors, by `(plugin_id, setting_key, row_index, field_key)`.
    list_fields: RefCell<ListFieldMap>,
    /// Last stored array seen for each `Kind::List` setting, so external updates rebuild cached boxes.
    list_snapshots: RefCell<HashMap<(&'static str, &'static str), serde_json::Value>>,
    /// What the last import did, or why it failed.
    pub(in crate::ui) outcome: Option<Result<Report, String>>,
    /// Where the last export was written.
    exported: Option<String>,
}

/// The largest backup read (a full Equicord backup measured about 100 KB).
const MAX_BACKUP_BYTES: u64 = 16 * 1024 * 1024;

fn heading(text: &'static str) -> AnyElement {
    div()
        .pb(px(20.))
        .text_size(px(24.))
        .line_height(px(32.))
        .font_weight(FontWeight(500.))
        .text_color(color("--text-strong"))
        .child(text)
        .into_any_element()
}

fn label(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(16.))
        .line_height(px(20.))
        .font_weight(FontWeight(500.))
        .text_color(color("--text-strong"))
        .child(text.into())
}

fn subtle(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(14.))
        .line_height(px(18.))
        .text_color(color("--text-subtle"))
        .child(text.into())
}

/// A row: label and description on the left, the control at the end.
fn row(title: impl Into<SharedString>, description: &str, control: impl IntoElement) -> AnyElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(label(title))
                .when(!description.is_empty(), |this| {
                    this.child(subtle(description.to_owned()))
                }),
        )
        .child(control)
        .into_any_element()
}

/// A choice of a plugin setting, with its values filled in.
fn option_text(name: &'static str) -> SharedString {
    if plugins::is_word(name) { plugins::word(name).into() } else { crate::ui::message_text::filled(name) }
}

/// Whether `text` or its message in the chosen language has `query` in it, ignoring case.
fn reads(text: &'static str, query: &str) -> bool {
    plugins::word_in_english(text).to_lowercase().contains(&query.to_lowercase())
        || dc_intl::lowercase(plugins::word(text)).contains(&dc_intl::lowercase(query))
}

/// What a plugin's card, tags and settings say in the chosen language, in small letters and a line each. Every frame
/// of a search reads all of them, so they are kept until the language changes.
fn shown_texts(def: &Def) -> Rc<str> {
    thread_local! {
        static TEXTS: RefCell<(u64, HashMap<&'static str, Rc<str>>)> = RefCell::default();
    }
    TEXTS.with_borrow_mut(|(generation, texts)| {
        if *generation != dc_intl::generation() {
            *generation = dc_intl::generation();
            texts.clear();
        }
        let made = || {
            let tags = plugins::tags_for(def.id).iter().map(|tag| tag.label());
            let settings = def
                .settings
                .iter()
                .flat_map(|setting| [setting.label, setting.description]);
            let lines: Vec<String> = std::iter::once(def.description)
                .chain(tags)
                .chain(settings)
                .map(|text| dc_intl::lowercase(plugins::word(text)))
                .collect();
            lines.join("\n").into()
        };
        texts.entry(def.id).or_insert_with(made).clone()
    })
}

/// The settings that the plugin search matches: name (including compact/acronym), description, authors, tags, and
/// setting labels, ignoring case. Descriptions, tags and settings are found by their English and by their shown text.
fn matches(def: &Def, query: &str) -> bool {
    let shown = dc_intl::lowercase(query.trim());
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let found = |text: &str| text.to_lowercase().contains(&query);
    let compact: String = query.chars().filter(|c| !c.is_whitespace()).collect();
    let acronym: String = def
        .name
        .chars()
        .filter(|c| c.is_ascii_uppercase())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    found(def.name)
        || plugins::native::other_names(def.id)
            .iter()
            .any(|name| found(name) || name.to_lowercase().contains(&compact))
        || (!compact.is_empty() && def.name.to_lowercase().contains(&compact))
        || (!compact.is_empty() && acronym.contains(&compact))
        || found(def.description)
        || def.authors.iter().any(|author| found(author))
        || plugins::tags_for(def.id)
            .iter()
            .any(|tag| found(plugins::word_in_english(tag.label())))
        || def
            .settings
            .iter()
            .any(|setting| found(plugins::word_in_english(setting.label)) || found(setting.description))
        || (dc_intl::locale() != dc_intl::DEFAULT_LOCALE && shown_texts(def).contains(&shown))
}

fn filter_plugins(
    state: &plugins::State,
    query: &str,
    status: StatusFilter,
    selected_tags: &[PluginTag],
    is_new: impl Fn(&str) -> bool,
) -> Vec<&'static Def> {
    let mut out: Vec<&'static Def> = plugins::DEFS
        .iter()
        .filter(|def| match status {
            StatusFilter::All => true,
            StatusFilter::Favorites => state.favorite(def.id),
            StatusFilter::Enabled => state.enabled(def.id),
            StatusFilter::Disabled => !state.enabled(def.id),
            StatusFilter::New => is_new(def.id),
            StatusFilter::Vencord => def.origin == Origin::Vencord,
            StatusFilter::Equicord => def.origin == Origin::Equicord,
        })
        .filter(|def| {
            selected_tags
                .iter()
                .all(|tag| plugins::tags_for(def.id).contains(tag))
        })
        .filter(|def| matches(def, query))
        .collect();
    out.sort_by_key(|def| !state.favorite(def.id));
    out
}

/// What an empty list says: how the app does it when the search names a plugin it needs none for.
fn no_plugins_line(query: &str) -> String {
    let built_in = plugins::native::built_in_like(query);
    if built_in.is_empty() {
        return dc_intl::tr("No plugins meet the search criteria.").to_owned();
    }
    built_in
        .iter()
        .map(|(name, how)| dc_intl::msg!("plugins.native", name = name, how = dc_intl::tr(how)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The report of an import, in words.
fn report_lines(report: &Report) -> Vec<String> {
    let count = |key: &str, count: usize| dc_intl::format(key, &[("count", count.into())]);
    let mut lines = vec![dc_intl::format(
        "plugins.imported",
        &[("count", report.ported.len().into()), ("on", report.turned_on.into())],
    )];
    if !report.kept.is_empty() {
        lines.push(count("plugins.imported-later", report.kept.len()));
    }
    if !report.built_in.is_empty() {
        lines.push(dc_intl::msg!("plugins.imported-native", names = report.built_in.join(", ")));
    }
    if !report.invalid.is_empty() {
        lines.push(dc_intl::msg!("plugins.imported-invalid", names = report.invalid.join(", ")));
    }
    if let Some(people) = report
        .voice_totals
        .as_ref()
        .and_then(|totals| totals.as_object())
    {
        lines.push(count("plugins.imported-voice", people.len()));
    }
    if let Some(accounts) = report
        .pinned_categories
        .as_ref()
        .and_then(|categories| categories.as_object())
    {
        let categories = accounts
            .values()
            .filter_map(|list| Some(list.as_array()?.len()))
            .sum();
        lines.push(count("plugins.imported-pins", categories));
    }
    if let Some(icons) = report
        .folder_icons
        .as_ref()
        .and_then(|icons| icons.as_object())
    {
        lines.push(count("plugins.imported-icons", icons.len()));
    }
    if let Some(users) = report
        .edited_users
        .as_ref()
        .and_then(|users| users.as_object())
    {
        lines.push(count("plugins.imported-edits", users.len()));
    }
    for skipped in &report.skipped {
        lines.push(dc_intl::msg!("plugins.imported-skipped", name = skipped));
    }
    lines
}

/// Reads a backup file and applies it.
fn import_file(path: &std::path::Path) -> Result<Report, String> {
    let size = std::fs::metadata(path)
        .map_err(|_| "The file could not be read.".to_owned())?
        .len();
    if size > MAX_BACKUP_BYTES {
        return Err("The file is too large to be a plugin backup.".to_owned());
    }
    let bytes = std::fs::read(path).map_err(|_| "The file could not be read.".to_owned())?;
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "The file is not JSON.".to_owned())?;
    let mut outcome = Err(String::new());
    plugins::update(|state| {
        outcome = plugins::import(state, &value).map_err(|error| error.to_string());
    });
    if let Ok(Report {
        voice_totals,
        pinned_categories,
        folder_icons,
        edited_users,
        ..
    }) = &outcome
    {
        if let Some(totals) = voice_totals {
            crate::ui::plugin_hooks::import_voice_totals(totals);
        }
        if let Some(categories) = pinned_categories {
            crate::ui::plugin_hooks::import_pinned_categories(categories);
        }
        if let Some(icons) = folder_icons {
            crate::ui::plugin_hooks::import_folder_icons(icons);
        }
        if let Some(users) = edited_users {
            plugins::edit_users::import(users);
        }
    }
    outcome
}

impl Root {
    pub(super) fn plugin_search_ready(&mut self, cx: &mut Context<Self>) {
        if self.settings_extra.mods.search.is_none() {
            let editor = cx.new(|cx| {
                let mut editor = crate::editor::Editor::search(super::search::field_style(), cx);
                editor.set_keeps_text(true);
                editor.set_placeholder_message("Search plugins");
                editor
            });
            self.settings_extra.mods.search_sub = Some(
                cx.subscribe(&editor, |_, _, _: &crate::editor::EditorEvent, cx| {
                    cx.notify()
                }),
            );
            self.settings_extra.mods.search = Some(editor);
        }
        if self.settings_extra.mods.tag_search.is_none() {
            let tag_editor = cx.new(|cx| {
                let mut editor = crate::editor::Editor::search(super::search::field_style(), cx);
                editor.set_keeps_text(true);
                editor.set_placeholder_message("Filter by Tags");
                editor
            });
            self.settings_extra.mods.tag_search_sub = Some(cx.subscribe(
                &tag_editor,
                |this, _, event: &crate::editor::EditorEvent, cx| {
                    if matches!(event, crate::editor::EditorEvent::Edited) {
                        this.settings_extra.mods.open_filter = Some(FilterDropdown::Tags);
                        cx.notify();
                    }
                },
            ));
            self.settings_extra.mods.tag_search = Some(tag_editor);
        }
    }

    pub(in crate::ui) fn plugin_filter_open(&self) -> bool {
        self.settings_extra.mods.open_filter.is_some()
    }

    pub(in crate::ui) fn close_plugin_filter(&mut self) {
        self.settings_extra.mods.open_filter = None;
    }

    fn plugin_query(&self, cx: &gpui::App) -> String {
        self.settings_extra
            .mods
            .search
            .as_ref()
            .map(|editor| editor.read(cx).text().trim().to_owned())
            .unwrap_or_default()
    }

    fn plugin_tag_query(&self, cx: &gpui::App) -> String {
        self.settings_extra
            .mods
            .tag_search
            .as_ref()
            .map(|editor| editor.read(cx).text().trim().to_owned())
            .unwrap_or_default()
    }

    fn toggle_plugin_tag(&mut self, tag: PluginTag, cx: &mut Context<Self>) {
        let tags = &mut self.settings_extra.mods.selected_tags;
        if let Some(pos) = tags.iter().position(|t| *t == tag) {
            tags.remove(pos);
        } else {
            tags.push(tag);
            tags.sort();
        }
        cx.notify();
    }

    /// Resets the Plugins list back to the top when opening or re-clicking the Plugins page.
    pub(super) fn plugins_scroll_to_top(&self) {
        if let Some(list) = &self.settings_extra.mods.list {
            list.scroll_to(ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
        }
    }

    fn plugins_remeasure_card(&self, id: &str) {
        let Some(list) = &self.settings_extra.mods.list else {
            return;
        };
        if let Some(pos) = self
            .settings_extra
            .mods
            .cached_shown
            .iter()
            .position(|def| def.id == id)
        {
            list.remeasure_items((pos + 1)..(pos + 2));
        }
    }

    /// Virtualized Plugins page (`gpui::list`) with a draggable `auto_tqapBM` scrollbar so only visible cards are
    /// built, laid out, shaped, and painted during scroll.
    pub(super) fn plugins_list_view(&mut self, nudge: f32, cx: &mut Context<Self>) -> AnyElement {
        let state = Rc::new(plugins::snapshot());
        let rev = plugins::revision();
        let query = self.plugin_query(cx);
        let tag_query = self.plugin_tag_query(cx);
        let mods = &mut self.settings_extra.mods;
        let next_shown = filter_plugins(
            &state,
            &query,
            mods.status,
            &mods.selected_tags,
            is_plugin_new,
        );
        let tags_had_chips = !mods.cached_tags.is_empty();
        let tags_have_chips = !mods.selected_tags.is_empty();
        let filter_changed = mods.list.is_none()
            || mods.cached_query != query
            || mods.cached_status != mods.status
            || mods.cached_tags != mods.selected_tags;
        let list_changed = filter_changed
            || mods.cached_shown.len() != next_shown.len()
            || mods
                .cached_shown
                .iter()
                .zip(&next_shown)
                .any(|(a, b)| a.id != b.id);
        if list_changed {
            let prev_top = mods
                .list
                .as_ref()
                .map(|existing| existing.logical_scroll_top());
            mods.cached_shown = next_shown;
            mods.cached_query = query;
            mods.cached_status = mods.status;
            mods.cached_tags = mods.selected_tags.clone();
            mods.cached_rev = rev;
            let count = 1 + mods.cached_shown.len().max(1);
            let mut list = ListState::new(count, ListAlignment::Top, px(400.));
            if mods.cached_shown.len() <= MEASURE_ALL_LIMIT {
                list = list.measure_all();
            } else {
                list = list.with_uniform_item_height(px(CARD_HEIGHT_HINT));
            }
            if !filter_changed && let Some(prev) = prev_top {
                list.scroll_to(ListOffset {
                    item_ix: prev.item_ix.min(count.saturating_sub(1)),
                    offset_in_item: prev.offset_in_item,
                });
            }
            mods.list = Some(list);
        } else {
            if tags_had_chips != tags_have_chips
                && let Some(existing) = &mods.list
            {
                existing.remeasure_items(0..1);
            }
            if mods.cached_rev != rev {
                mods.cached_rev = rev;
                if let Some(existing) = &mods.list {
                    existing.remeasure_items(0..1);
                    for &id in &mods.expanded {
                        if let Some(pos) = mods.cached_shown.iter().position(|def| def.id == id) {
                            existing.remeasure_items((pos + 1)..(pos + 2));
                        }
                    }
                }
            }
        }
        let status = mods.status;
        let selected_tags = mods.selected_tags.clone();
        let open_filter = mods.open_filter;
        let tag_scroll = mods.tag_list_scroll.clone();
        let list_state = mods.list.clone().expect("plugins list initialized");
        let list_for_bar = list_state.clone();
        let shown_len = mods.cached_shown.len();
        let (known_total, scroll_to_px) = if shown_len > MEASURE_ALL_LIMIT {
            let heights = plugin_item_heights(&mods.cached_shown, &mods.expanded, tags_have_chips);
            let top = list_state.logical_scroll_top();
            let before: f32 = heights[..top.item_ix.min(heights.len())].iter().sum();
            let total: f32 = heights.iter().sum();
            let offset = before + f32::from(top.offset_in_item);
            let jump_list = list_state.clone();
            let jump: Rc<dyn Fn(f32)> = Rc::new(move |target: f32| {
                let mut acc = 0.0f32;
                for (ix, &h) in heights.iter().enumerate() {
                    if acc + h > target || ix + 1 == heights.len() {
                        jump_list.scroll_to(ListOffset {
                            item_ix: ix,
                            offset_in_item: px((target - acc).max(0.)),
                        });
                        return;
                    }
                    acc += h;
                }
            });
            (Some((total, offset)), Some(jump))
        } else {
            (None, None)
        };
        let list_el = list(
            list_state,
            cx.processor(move |this, index, window, cx| {
                motion::enter_view(window.current_view());
                let centered = |child: AnyElement| {
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .px(px(16.))
                        .child(
                            div()
                                .w_full()
                                .min_w(px(300.))
                                .max_w(px(728.))
                                .ml(px(nudge))
                                .px(px(16.))
                                .overflow_x_hidden()
                                .flex()
                                .flex_col()
                                .child(child),
                        )
                        .into_any_element()
                };
                let item = if index == 0 {
                    let mut header = Vec::new();
                    let enabled_count = state.enabled_count();
                    let total_count = plugins::DEFS.len();
                    let master_switch = this.settings_stop(
                        render::plugin_switch(
                            "mods-master".into(),
                            state.master,
                            |this, on| {
                                plugins::update(|state| state.master = on);
                                this.refresh_notification_badge();
                            },
                            cx,
                        ),
                        "mods-master",
                        16.,
                        cx,
                    );
                    header.push(
                        div()
                            .mb(px(12.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_baseline()
                                            .gap(px(8.))
                                            .child(label(dc_intl::tr("Enable plugins")))
                                            .child(
                                                div()
                                                    .text_size(px(13.))
                                                    .line_height(px(18.))
                                                    .text_color(color("--text-muted"))
                                                    .child(if state.master {
                                                        dc_intl::msg!("plugins.count-on", on = enabled_count, total = total_count)
                                                    } else {
                                                        dc_intl::tr("All off").to_owned()
                                                    }),
                                            ),
                                    )
                                    .child(subtle(dc_intl::t("plugins.enable-about"))),
                            )
                            .child(master_switch)
                            .into_any_element(),
                    );
                    header.push(
                        this.settings_stop(
                            div()
                                .id("plugins-open-backup")
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.))
                                .min_h(px(48.))
                                .mx(px(-12.))
                                .p(px(12.))
                                .rounded(px(16.))
                                .cursor_pointer()
                                .hover(|style| {
                                    style.bg(color("--interactive-background-hover"))
                                }),
                            "plugins-open-backup",
                            16.,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_subpage_open(
                                super::actions::Subpage::BackupRestore,
                                cx,
                            );
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(label(dc_intl::tr("Backup & Restore")))
                                .child(subtle(dc_intl::tr("Import or export your plugin settings."))),
                        )
                        .child(mask_icon(
                            "settings_chevron",
                            24.,
                            "--interactive-text-default",
                        ))
                        .into_any_element(),
                    );
                    header.push(
                        div()
                            .my(px(20.))
                            .h(px(1.))
                            .bg(color("--border-subtle"))
                            .into_any_element(),
                    );
                    if let Some(editor) = this.settings_extra.mods.search.clone() {
                        let focused =
                            gpui::Focusable::focus_handle(editor.read(cx), cx).is_focused(window);
                        let has_text = !editor.read(cx).text().is_empty();
                        let clear_editor = editor.clone();
                        header.push(
                            div()
                                .mb(px(8.))
                                .h(px(40.))
                                .px(px(8.)).cursor_text().on_mouse_down(gpui::MouseButton::Left,crate::editor::Editor::focus_on_padding(&editor,cx))
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(color(if focused {
                                    "--input-border-active"
                                } else {
                                    "--input-border-default"
                                }))
                                .bg(color("--input-background-default"))
                                .child(mask_icon("settings_search", 16., "--icon-default"))
                                .child(div().flex_1().min_w(px(0.)).child(editor))
                                .when(has_text, |row| {
                                    row.child(
                                        div()
                                            .id("plugins-search-clear")
                                            .size(px(24.))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.))
                                            .cursor_pointer()
                                            .hover(|s| s.bg(color("--background-mod-normal")))
                                            .child(mask_icon("settings_close", 14., "--icon-default"))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                clear_editor.update(cx, |ed, cx| {
                                                    ed.set_text("");
                                                    cx.notify();
                                                });
                                                this.plugins_scroll_to_top();
                                                cx.notify();
                                            })),
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                    let status_open =
                        this.settings_extra.mods.open_filter == Some(FilterDropdown::Status);
                    let tags_open =
                        this.settings_extra.mods.open_filter == Some(FilterDropdown::Tags);
                    let status_trigger = render::select_field_open(
                        dc_intl::tr(this.settings_extra.mods.status.label()),
                        None,
                        status_open,
                    )
                    .id("plugins-status-field")
                    .relative()
                    .child(this.anchor_probe("plugins-status-field"))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_extra.mods.open_filter =
                            if this.settings_extra.mods.open_filter == Some(FilterDropdown::Status)
                            {
                                None
                            } else {
                                Some(FilterDropdown::Status)
                            };
                        cx.notify();
                    }));
                    let tag_editor_opt = this.settings_extra.mods.tag_search.clone();
                    let tag_focused = tag_editor_opt.as_ref().is_some_and(|ed| {
                        gpui::Focusable::focus_handle(ed.read(cx), cx).is_focused(window)
                    });
                    let tag_has_text = tag_editor_opt
                        .as_ref()
                        .is_some_and(|ed| !ed.read(cx).text().is_empty());
                    let tag_count = this.settings_extra.mods.selected_tags.len();
                    let focus_tag_editor = tag_editor_opt.clone();
                    let clear_tag_editor = tag_editor_opt.clone();
                    let tags_trigger = div()
                        .id("plugins-tags-field")
                        .relative()
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(40.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if tags_open || tag_focused {
                            color("--text-brand")
                        } else {
                            color("--input-border-default")
                        })
                        .bg(color("--input-background-default"))
                        .pl(px(12.))
                        .pr(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .cursor_text()
                        .child(this.anchor_probe("plugins-tags-field"))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .capture_any_mouse_down(cx.listener(
                                    |this, _: &gpui::MouseDownEvent, _, cx| {
                                        this.settings_extra.mods.open_filter =
                                            Some(FilterDropdown::Tags);
                                        cx.notify();
                                    },
                                ))
                                .children(tag_editor_opt),
                        )
                        .when(tag_count > 0 && !tag_has_text, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .h(px(20.))
                                    .rounded(px(10.))
                                    .bg(color("--brand-500"))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight(700.))
                                    .text_color(color("--white"))
                                    .child(format!("{tag_count}")),
                            )
                        })
                        .when(tag_count > 0 || tag_has_text, |row| {
                            row.child(
                                div()
                                    .id("plugins-tags-clear")
                                    .size(px(24.))
                                    .flex_none()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(|s| s.bg(color("--background-mod-normal")))
                                    .child(mask_icon("settings_close", 13., "--icon-default"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.settings_extra.mods.selected_tags.clear();
                                        if let Some(ed) = &clear_tag_editor {
                                            ed.update(cx, |ed, cx| {
                                                ed.set_text("");
                                                cx.notify();
                                            });
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            div()
                                .id("plugins-tags-chevron")
                                .flex_none()
                                .w(px(28.))
                                .h(px(32.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    mask_icon("settings_select_chevron", 20., "--text-strong")
                                        .when(tags_open, |ico| {
                                            ico.with_transformation(gpui::Transformation::rotate(
                                                gpui::percentage(0.5),
                                            ))
                                        }),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.settings_extra.mods.open_filter =
                                        if this.settings_extra.mods.open_filter
                                            == Some(FilterDropdown::Tags)
                                        {
                                            None
                                        } else {
                                            Some(FilterDropdown::Tags)
                                        };
                                    cx.notify();
                                })),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.settings_extra.mods.open_filter = Some(FilterDropdown::Tags);
                            if let Some(ed) = &focus_tag_editor {
                                let handle = gpui::Focusable::focus_handle(ed.read(cx), cx);
                                window.focus(&handle, cx);
                            }
                            cx.notify();
                        }));
                    header.push(
                        div()
                            .mb(px(if tag_count > 0 { 8. } else { 16. }))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w(px(0.)).child(status_trigger))
                            .child(tags_trigger)
                            .into_any_element(),
                    );
                    if !this.settings_extra.mods.selected_tags.is_empty() {
                        let selected = this.settings_extra.mods.selected_tags.clone();
                        header.push(
                            div()
                                .mb(px(16.))
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(6.))
                                .children(selected.iter().copied().map(|tag| {
                                    div()
                                        .id(SharedString::from(format!(
                                            "plugin-tag-chip-{}",
                                            tag.label()
                                        )))
                                        .h(px(24.))
                                        .px(px(8.))
                                        .rounded(px(6.))
                                        .bg(color("--background-mod-normal"))
                                        .hover(|s| s.bg(color("--background-mod-strong")))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .text_size(px(12.))
                                        .text_color(color("--text-strong"))
                                        .child(plugins::word(tag.label()))
                                        .child(mask_icon("settings_close", 10., "--text-muted"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_plugin_tag(tag, cx);
                                        }))
                                }))
                                .when(selected.len() > 1, |row| {
                                    row.child(
                                        div()
                                            .id("plugin-tags-chip-clear-all")
                                            .h(px(24.))
                                            .px(px(8.))
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .text_size(px(12.))
                                            .text_color(color("--text-muted"))
                                            .hover(|s| s.text_color(color("--text-strong")))
                                            .child(dc_intl::tr("Clear"))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.settings_extra.mods.selected_tags.clear();
                                                cx.notify();
                                            })),
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                    centered(
                        div()
                            .pt(px(64.))
                            .pb(px(8.))
                            .flex()
                            .flex_col()
                            .children(header)
                            .into_any_element(),
                    )
                } else if shown_len == 0 {
                    centered(
                        div()
                            .pb(px(65.))
                            .child(subtle(no_plugins_line(
                                &this.settings_extra.mods.cached_query,
                            )))
                            .into_any_element(),
                    )
                } else if let Some(&def) = this.settings_extra.mods.cached_shown.get(index - 1) {
                    let is_last = index == shown_len;
                    centered(
                        div()
                            .pb(px(if is_last { 65. } else { 8. }))
                            .child(this.plugin_card(def, &state, cx))
                            .into_any_element(),
                    )
                } else {
                    div().into_any_element()
                };
                motion::leave_view();
                item
            }),
        )
        .size_full();
        let dropdown = open_filter.and_then(|kind| {
            self.plugins_filter_dropdown(kind, status, &selected_tags, &tag_query, tag_scroll, cx)
        });
        div()
            .id("settings-content")
            .relative()
            .size_full()
            .child(list_el)
            .child(scrollbar::list_vertical(
                list_for_bar,
                scrollbar::AUTO,
                false,
                known_total,
                scroll_to_px,
            ))
            .children(dropdown)
            .into_any_element()
    }

    fn plugins_filter_dropdown(
        &self,
        kind: FilterDropdown,
        status: StatusFilter,
        selected_tags: &[PluginTag],
        tag_query: &str,
        tag_scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let anchor_key = match kind {
            FilterDropdown::Status => "plugins-status-field",
            FilterDropdown::Tags => "plugins-tags-field",
        };
        let anchor = self.tip_anchors.borrow().get(anchor_key).copied()?;
        if f32::from(anchor.bottom()) < 56. || f32::from(anchor.top()) >= self.viewport.1 {
            return None;
        }
        let body = match kind {
            FilterDropdown::Status => {
                let items: Vec<AnyElement> = StatusFilter::ALL
                    .iter()
                    .copied()
                    .map(|option| {
                        let chosen = option == status;
                        div()
                            .id(SharedString::from(format!(
                                "plugins-status-option-{}",
                                option.label()
                            )))
                            .flex_none()
                            .h(px(38.))
                            .px(px(10.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(|s| s.bg(color("--background-mod-normal")))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(15.))
                                    .line_height(px(20.))
                                    .text_color(color("--text-strong"))
                                    .child(dc_intl::tr(option.label())),
                            )
                            .when(chosen, |row| {
                                row.child(mask_icon("select_check", 18., "--text-strong"))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.settings_extra.mods.status = option;
                                this.settings_extra.mods.open_filter = None;
                                this.plugins_scroll_to_top();
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect();
                div().flex().flex_col().children(items).into_any_element()
            }
            FilterDropdown::Tags => {
                let matched_tags: Vec<PluginTag> = PluginTag::ALL
                    .iter()
                    .copied()
                    .filter(|tag| tag_query.is_empty() || reads(tag.label(), tag_query))
                    .collect();
                if matched_tags.is_empty() {
                    div()
                        .h(px(48.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .text_size(px(14.))
                        .text_color(color("--text-muted"))
                        .child(dc_intl::tr("No tags match."))
                        .into_any_element()
                } else {
                    let rows: Vec<AnyElement> = matched_tags
                        .into_iter()
                        .map(|tag| {
                            let checked = selected_tags.contains(&tag);
                            div()
                                .id(SharedString::from(format!(
                                    "plugins-tag-option-{}",
                                    tag.label()
                                )))
                                .flex_none()
                                .h(px(36.))
                                .px(px(10.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(|s| s.bg(color("--background-mod-normal")))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(15.))
                                        .line_height(px(20.))
                                        .text_color(color("--text-strong"))
                                        .child(plugins::word(tag.label())),
                                )
                                .child(
                                    div()
                                        .size(px(18.))
                                        .flex_none()
                                        .rounded(px(4.))
                                        .border_1()
                                        .border_color(color(if checked {
                                            "--brand-500"
                                        } else {
                                            "--input-border-default"
                                        }))
                                        .when(checked, |bx| {
                                            bx.bg(color("--brand-500")).child(mask_icon(
                                                "checkbox_check",
                                                12.,
                                                "--white",
                                            ))
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center(),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_plugin_tag(tag, cx);
                                }))
                                .into_any_element()
                        })
                        .collect();
                    div()
                        .relative()
                        .w_full()
                        .child(
                            div()
                                .id("plugins-tags-rows")
                                .w_full()
                                .max_h(px(240.))
                                .overflow_y_scroll()
                                .track_scroll(&tag_scroll)
                                .child(div().flex().flex_col().children(rows)),
                        )
                        .child(super::auto_scrollbar(tag_scroll))
                        .into_any_element()
                }
            }
        };
        let est_h = match kind {
            FilterDropdown::Status => (StatusFilter::ALL.len() as f32 * 38. + 10.).min(276.),
            FilterDropdown::Tags => 248.,
        };
        let below = self.viewport.1 - f32::from(anchor.bottom()) - 12.;
        let above = f32::from(anchor.top()) - 56.;
        let flip_up = below < est_h && above > below;
        let pos = gpui::point(
            anchor.left(),
            if flip_up {
                anchor.top() - px(4.)
            } else {
                anchor.bottom() + px(4.)
            },
        );
        let menu = div()
            .id("plugins-filter-dropdown")
            .occlude()
            .w(anchor.size.width)
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(color("--background-surface-higher"))
            .shadow(vec![gpui::BoxShadow {
                color: gpui::hsla(0., 0., 0., 0.16),
                offset: gpui::point(px(0.), px(2.)),
                blur_radius: px(8.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(body)
            .on_mouse_down_out(
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    if this.settings_extra.mods.open_filter != Some(kind) {
                        return;
                    }
                    let in_trigger = this
                        .tip_anchors
                        .borrow()
                        .get(anchor_key)
                        .is_some_and(|bounds| bounds.contains(&event.position));
                    if !in_trigger {
                        this.settings_extra.mods.open_filter = None;
                        cx.notify();
                    }
                }),
            );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(if flip_up {
                        gpui::Anchor::BottomLeft
                    } else {
                        gpui::Anchor::TopLeft
                    })
                    .position(pos)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    fn plugin_card(
        &self,
        def: &'static Def,
        state: &plugins::State,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = def.id;
        let open = self.settings_extra.mods.expanded.contains(id);
        let enabled = state.enabled(id);
        let favorited = state.favorite(id);
        let favorite = self.with_tip(
            format!("plugin-fav-tip-{id}"),
            super::super::tooltip::Tip::text(
                if favorited {
                    dc_intl::tr("Remove Favorite")
                } else {
                    dc_intl::tr("Favorite")
                },
                super::super::tooltip::Side::Top,
            ),
            div()
                .id(SharedString::from(format!("plugin-fav-{id}")))
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|style| style.bg(color("--control-icon-only-background-hover")))
                .on_click(cx.listener(move |_, _, _, cx| {
                    plugins::update(|state| state.set_favorite(id, !favorited));
                    cx.notify();
                }))
                .child(mask_icon(
                    if favorited {
                        "gif_favorite_filled"
                    } else {
                        "gif_favorite"
                    },
                    18.,
                    if favorited {
                        "--status-warning"
                    } else {
                        "--icon-default"
                    },
                )),
            cx,
        );
        let toggle = render::plugin_switch(
            SharedString::from(format!("plugin-switch-{id}")),
            enabled,
            move |this, on| this.switch_plugin(id, on),
            cx,
        )
        // Its own switch does nothing while the one over all plugins is off.
        .when(!state.master, |toggle| toggle.opacity(0.4))
        .into_any_element();
        // Not in the plugins' settings model: a plugin's own section (`COMPONENT` settings, `plugin_hooks.rs`).
        let own = super::super::plugin_hooks::has_own_section(id);
        let fold = (!def.settings.is_empty() || own).then(|| {
            div()
                .id(SharedString::from(format!("plugin-fold-{id}")))
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|style| style.bg(color("--control-icon-only-background-hover")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let expanded = &mut this.settings_extra.mods.expanded;
                    if !expanded.remove(id) {
                        expanded.insert(id);
                        this.plugin_fields_ready(def, cx);
                    }
                    this.plugins_remeasure_card(id);
                    cx.notify();
                }))
                .child(mask_icon(
                    if open {
                        "settings_accordion_closed"
                    } else {
                        "settings_accordion_open"
                    },
                    20.,
                    "--text-default",
                ))
        });
        let head = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(label(def.name))
                            .child(
                                div()
                                    .px(px(6.))
                                    .rounded(px(4.))
                                    .bg(color("--background-mod-normal"))
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(color("--text-muted"))
                                    .child(def.origin.name()),
                            )
                            .when(enabled && !state.master, |hdr| {
                                hdr.child(
                                    div()
                                        .flex_none()
                                        .px(px(6.))
                                        .rounded(px(4.))
                                        .bg(color("--background-mod-normal"))
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .text_color(color("--text-feedback-warning"))
                                        .child(dc_intl::tr("Not running, all plugins are off")),
                                )
                            })
                            .when(is_plugin_new(id), |hdr| {
                                hdr.child(
                                    div()
                                        .px(px(6.))
                                        .rounded(px(4.))
                                        .bg(color("--status-positive"))
                                        .text_size(px(10.))
                                        .font_weight(FontWeight(700.))
                                        .text_color(color("--white"))
                                        .child(dc_intl::tr("NEW")),
                                )
                            }),
                    )
                    .child(subtle(dc_intl::tr(def.description)))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(color("--text-muted"))
                            .child(if def.origin == Origin::Gravecord {
                                dc_intl::tr("Made for gravecord").to_owned()
                            } else {
                                dc_intl::msg!("plugins.based-on", origin = def.origin.name(), name = def.source)
                            }),
                    )
                    // Vencord's plugin modal names the original's authors; here they follow its source.
                    .when(def.origin != Origin::Gravecord, |column| {
                        column.child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(color("--text-muted"))
                                .child(dc_intl::msg!("plugins.authors", names = def.authors.join(", "))),
                        )
                    }),
            )
            .child(favorite)
            .children(fold)
            .child(toggle);
        div()
            .id(SharedString::from(format!("plugin-card-{id}")))
            .p(px(16.))
            .rounded(px(8.))
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(solid("--background-base-lower"))
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(head)
            .when(open, |this| {
                this.child(div().h(px(1.)).bg(color("--border-subtle")))
                    .children(
                        def.settings
                            .iter()
                            .filter(|setting| shown(def, setting, state))
                            .map(|setting| self.plugin_setting(def, setting, state, cx)),
                    )
                    .children(self.plugin_own_section(id, cx))
            })
            .into_any_element()
    }

    fn plugin_setting(
        &self,
        def: &'static Def,
        setting: &'static plugins::Setting,
        state: &plugins::State,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = def.id;
        let key = setting.key;
        let value = state.value(id, key);
        // A setting with nothing to act on yet says so under itself (`IDLE_SETTINGS`).
        let idle = plugins::IDLE_SETTINGS
            .iter()
            .find(|(idle_id, idle_key, _)| *idle_id == id && *idle_key == key)
            .map(|(_, _, why)| {
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(color("--text-feedback-warning"))
                    .child(dc_intl::msg!("plugins.idle", why = dc_intl::tr(why)))
            });
        let control = match &setting.kind {
            Kind::Switch { .. } => row(
                plugins::word(setting.label),
                &crate::ui::message_text::filled(setting.description),
                render::plugin_switch(
                    SharedString::from(format!("plugin-setting-{id}-{key}")),
                    value.as_bool().unwrap_or(false),
                    move |this, on| {
                        plugins::update(|state| {
                            state.set_value(id, key, &serde_json::Value::Bool(on));
                        });
                        if id == "NoPendingCount" {
                            this.refresh_notification_badge();
                        }
                    },
                    cx,
                ),
            ),
            Kind::Number { min, max, step, .. } => {
                let current = value.as_f64().unwrap_or(*min);
                let (min, max, step) = (*min, *max, *step);
                let stepper = |sign: f64, glyph: &'static str| {
                    let next = (current + sign * step).clamp(min, max);
                    div()
                        .id(SharedString::from(format!(
                            "plugin-step-{id}-{key}-{}",
                            if sign < 0. { "down" } else { "up" }
                        )))
                        .size(px(32.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color("--control-secondary-border-default"))
                        .bg(color("--control-secondary-background-default"))
                        .text_color(color("--control-secondary-text-default"))
                        .text_size(px(16.))
                        .cursor_pointer()
                        .hover(|style| style.bg(color("--control-secondary-background-hover")))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            plugins::update(|state| {
                                state.set_value(id, key, &serde_json::Value::from(next));
                            });
                            cx.notify();
                        }))
                        .child(glyph)
                };
                let shown = if current.fract() == 0. {
                    format!("{current:.0}")
                } else {
                    format!("{current}")
                };
                row(
                    plugins::word(setting.label),
                    dc_intl::tr(setting.description),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(stepper(-1., "\u{2212}"))
                        .child(
                            div()
                                .min_w(px(40.))
                                .flex()
                                .justify_center()
                                .text_size(px(16.))
                                .text_color(color("--text-strong"))
                                .child(shown),
                        )
                        .child(stepper(1., "+")),
                )
            }
            Kind::Select { options, .. } => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(label(plugins::word(setting.label)))
                .child(subtle(crate::ui::message_text::filled(setting.description)))
                .child(div().flex().flex_col().gap(px(4.)).children(
                    options.iter().enumerate().map(|(index, (name, lit))| {
                        let selected = lit.matches(&value);
                        let lit = *lit;
                        div()
                            .id(SharedString::from(format!(
                                "plugin-option-{id}-{key}-{index}"
                            )))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .p(px(8.))
                            .rounded(px(8.))
                            .cursor_pointer()
                            .when(selected, |this| this.bg(color("--background-mod-normal")))
                            .hover(|style| style.bg(color("--background-mod-muted")))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                plugins::update(|state| {
                                    state.set_value(id, key, &lit.to_value());
                                });
                                cx.notify();
                            }))
                            .child(render::radio_dot(selected))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(16.))
                                    .line_height(px(20.))
                                    .text_color(color("--text-default"))
                                    .child(option_text(name)),
                            )
                    }),
                ))
                .into_any_element(),
            Kind::Text { .. } => {
                let field = self.settings_extra.mods.fields.get(&(id, key)).cloned();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(label(plugins::word(setting.label)))
                    .child(subtle(crate::ui::message_text::filled(setting.description)))
                    .children(field.map(|editor| {
                        let focus = gpui::Focusable::focus_handle(editor.read(cx), cx);
                        div()
                            .min_h(px(40.))
                            .px(px(12.))
                            .py(px(10.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(color("--input-border-default"))
                            .bg(color("--input-background-default"))
                            .cursor_text()
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                                window.focus(&focus, cx);
                            })
                            .child(editor)
                    }))
                    .into_any_element()
            }
            Kind::List {
                fields,
                trailing_empty,
                object_key,
                ..
            } => self.list_setting_editor(
                id,
                key,
                plugins::word(setting.label),
                dc_intl::tr(setting.description),
                fields,
                *trailing_empty,
                *object_key,
                &value,
                cx,
            ),
        };
        match idle {
            Some(idle) => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(control)
                .child(idle)
                .into_any_element(),
            None => control,
        }
    }

    /// Makes the boxes of a plugin's text settings, filled with their values; typing stores the text.
    fn plugin_fields_ready(&mut self, def: &'static Def, cx: &mut Context<Self>) {
        let state = plugins::snapshot();
        for setting in def.settings {
            let Kind::Text { .. } = setting.kind else {
                continue;
            };
            let slot = (def.id, setting.key);
            if self.settings_extra.mods.fields.contains_key(&slot) {
                continue;
            }
            let value = state.value(def.id, setting.key);
            let editor = cx.new(|cx| {
                let mut editor = crate::editor::Editor::new(super::search::field_style(), cx);
                editor.set_text(value.as_str().unwrap_or(""));
                editor
            });
            let (id, key) = slot;
            let sub = cx.subscribe(
                &editor,
                move |_, editor, _: &crate::editor::EditorEvent, cx| {
                    let text = editor.read(cx).text().to_owned();
                    plugins::update(|state| {
                        state.set_value(id, key, &serde_json::Value::from(text));
                    });
                    cx.notify();
                },
            );
            self.settings_extra.mods.field_subs.push(sub);
            self.settings_extra.mods.fields.insert(slot, editor);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn list_setting_editor(
        &self,
        id: &'static str,
        key: &'static str,
        title: &'static str,
        description: &'static str,
        fields: &'static [ListField],
        trailing_empty: bool,
        object_key: Option<&'static str>,
        value: &serde_json::Value,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        {
            let mut snapshots = self.settings_extra.mods.list_snapshots.borrow_mut();
            if snapshots.get(&(id, key)) != Some(value) {
                self.settings_extra
                    .mods
                    .list_fields
                    .borrow_mut()
                    .retain(|(p, k, _, _), _| !(*p == id && *k == key));
                snapshots.insert((id, key), value.clone());
            }
        }
        let (rows, stored_len) = list_rows_for_editor(fields, value, trailing_empty);
        let stored_rows = value.as_array().cloned().unwrap_or_default();
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(label(title))
            .when(!description.is_empty(), |this| {
                this.child(subtle(description.to_owned()))
            });
        for (row_index, entry) in rows.iter().enumerate() {
            let is_trailing_empty =
                trailing_empty && row_index >= stored_len && list_row_empty(fields, entry);
            let row_title = self
                .plugin_list_row_title(id, key, entry, is_trailing_empty)
                .unwrap_or_else(|| {
                    list_row_title(fields, object_key, entry, row_index, is_trailing_empty)
                });
            let mut card = div()
                .p(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(color("--border-subtle"))
                .bg(solid("--background-base-low"))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .min_w_0()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--text-strong"))
                                .child(row_title),
                        )
                        .when(trailing_empty, |this| {
                            let stored_for_delete = stored_rows.clone();
                            this.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "plugin-list-delete-{id}-{key}-{row_index}"
                                    )))
                                    .flex_none()
                                    .size(px(28.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(color("--background-mod-subtle")))
                                    .child(super::super::icon(
                                        "menu_delete_message",
                                        18.,
                                        "--interactive-icon-default",
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(next) =
                                            list_row_removed(&stored_for_delete, row_index)
                                        {
                                            this.settings_extra
                                                .mods
                                                .list_snapshots
                                                .borrow_mut()
                                                .insert((id, key), next.clone());
                                            plugins::update(|state| {
                                                state.set_value(id, key, &next);
                                            });
                                        }
                                        this.settings_extra
                                            .mods
                                            .list_fields
                                            .borrow_mut()
                                            .retain(|(p, k, _, _), _| !(*p == id && *k == key));
                                        cx.notify();
                                    })),
                            )
                        }),
                );
            for field in fields {
                if Some(field.key) == object_key {
                    continue;
                }
                let current_val = entry
                    .get(field.key)
                    .cloned()
                    .unwrap_or_else(|| field.kind.default_value());
                match field.kind {
                    ListFieldKind::Text {
                        placeholder,
                        max_len,
                        ..
                    } => {
                        let initial = current_val.as_str().unwrap_or_default();
                        let editor = self.list_field_editor(
                            id,
                            key,
                            fields,
                            row_index,
                            field.key,
                            initial,
                            placeholder,
                            max_len,
                            cx,
                        );
                        let focus = gpui::Focusable::focus_handle(editor.read(cx), cx);
                        card = card.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .when(!field.label.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-default"))
                                            .child(plugins::word(field.label)),
                                    )
                                })
                                .child(
                                    div()
                                        .min_h(px(36.))
                                        .px(px(10.))
                                        .py(px(8.))
                                        .rounded(px(8.))
                                        .border_1()
                                        .border_color(color("--input-border-default"))
                                        .bg(color("--input-background-default"))
                                        .cursor_text()
                                        .on_mouse_down(
                                            gpui::MouseButton::Left,
                                            move |_, window, cx| {
                                                window.focus(&focus, cx);
                                            },
                                        )
                                        .child(editor),
                                ),
                        );
                    }
                    ListFieldKind::Select { options, .. } => {
                        let stored_for_select = stored_rows.clone();
                        card = card.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .when(!field.label.is_empty(), |this| {
                                    this.child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(16.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-default"))
                                            .child(plugins::word(field.label)),
                                    )
                                })
                                .child(div().flex().flex_col().gap(px(4.)).children(
                                    options.iter().enumerate().map(|(opt_idx, (opt_name, lit))| {
                                        let selected = lit.matches(&current_val);
                                        let lit = *lit;
                                        let stored_click = stored_for_select.clone();
                                        let field_key = field.key;
                                        div()
                                            .id(SharedString::from(format!(
                                                "plugin-list-opt-{id}-{key}-{row_index}-{field_key}-{opt_idx}"
                                            )))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .p(px(6.))
                                            .rounded(px(6.))
                                            .cursor_pointer()
                                            .when(selected, |this| {
                                                this.bg(color("--background-mod-normal"))
                                            })
                                            .hover(|style| style.bg(color("--background-mod-muted")))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let next = list_row_updated(
                                                    fields,
                                                    &stored_click,
                                                    row_index,
                                                    field_key,
                                                    lit.to_value(),
                                                );
                                                this.settings_extra
                                                    .mods
                                                    .list_snapshots
                                                    .borrow_mut()
                                                    .insert((id, key), next.clone());
                                                plugins::update(|state| {
                                                    state.set_value(id, key, &next);
                                                });
                                                cx.notify();
                                            }))
                                            .child(render::radio_dot(selected))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .text_size(px(14.))
                                                    .line_height(px(18.))
                                                    .text_color(color("--text-default"))
                                                    .child(plugins::word(opt_name)),
                                            )
                                    }),
                                )),
                        );
                    }
                    ListFieldKind::Switch { .. } => {
                        let on = current_val.as_bool().unwrap_or(false);
                        let stored_for_switch = stored_rows.clone();
                        let field_key = field.key;
                        card = card.child(row(
                            plugins::word(field.label),
                            dc_intl::tr(field.description),
                            render::plugin_switch(
                                SharedString::from(format!(
                                    "plugin-list-switch-{id}-{key}-{row_index}-{field_key}"
                                )),
                                on,
                                move |this, next_on| {
                                    let next = list_row_updated(
                                        fields,
                                        &stored_for_switch,
                                        row_index,
                                        field_key,
                                        serde_json::Value::Bool(next_on),
                                    );
                                    this.settings_extra
                                        .mods
                                        .list_snapshots
                                        .borrow_mut()
                                        .insert((id, key), next.clone());
                                    plugins::update(|state| {
                                        state.set_value(id, key, &next);
                                    });
                                },
                                cx,
                            ),
                        ));
                    }
                }
            }
            if let Some(err) = super::super::plugin_hooks::list_row_error(id, key, entry) {
                card = card.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(color("--text-feedback-critical"))
                        .child(err),
                );
            }
            list = list.child(card);
        }
        list.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn list_field_editor(
        &self,
        id: &'static str,
        key: &'static str,
        fields: &'static [ListField],
        row_index: usize,
        field_key: &'static str,
        initial: &str,
        placeholder: &'static str,
        max_len: usize,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<crate::editor::Editor> {
        let slot = (id, key, row_index, field_key);
        if let Some((editor, _)) = self.settings_extra.mods.list_fields.borrow().get(&slot) {
            return editor.clone();
        }
        let editor = cx.new(|cx| {
            let mut editor = crate::editor::Editor::new(super::search::field_style(), cx);
            editor.set_single_line(true);
            if !placeholder.is_empty() {
                editor.set_placeholder_message(placeholder);
            }
            editor.set_text(initial);
            editor
        });
        let sub = cx.subscribe(
            &editor,
            move |this, editor, _: &crate::editor::EditorEvent, cx| {
                let text: String = editor.read(cx).text().chars().take(max_len).collect();
                let current = plugins::snapshot().value(id, key);
                let stored = current.as_array().cloned().unwrap_or_default();
                let next = list_row_updated(
                    fields,
                    &stored,
                    row_index,
                    field_key,
                    serde_json::Value::from(text),
                );
                this.settings_extra
                    .mods
                    .list_snapshots
                    .borrow_mut()
                    .insert((id, key), next.clone());
                plugins::update(|state| {
                    state.set_value(id, key, &next);
                });
                cx.notify();
            },
        );
        self.settings_extra
            .mods
            .list_fields
            .borrow_mut()
            .insert(slot, (editor.clone(), sub));
        editor
    }

    /// Backup & Restore: import a backup, export ours.
    pub(super) fn backup_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let outcome = self
            .settings_extra
            .mods
            .outcome
            .as_ref()
            .map(|outcome| match outcome {
                Ok(report) => report_lines(report),
                Err(error) => vec![dc_intl::tr(error).to_owned()],
            });
        let failed = matches!(self.settings_extra.mods.outcome, Some(Err(_)));
        vec![
            heading(dc_intl::t("90bIv9")),
            row(
                dc_intl::tr("Import a backup"),
                dc_intl::t("plugins.import-about"),
                self.settings_stop(
                    div()
                        .id("mods-import-press")
                        .flex_none()
                        .rounded(px(8.))
                        .child(button("mods-import", dc_intl::t("90bIv9"), ButtonKind::Primary)),
                    "mods-import",
                    8.,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.pick_backup(cx))),
            ),
            div()
                .when_some(outcome, |this, lines| {
                    this.mt(px(16.))
                        .p(px(12.))
                        .rounded(px(8.))
                        .bg(color(if failed {
                            "--background-feedback-mod-critical"
                        } else {
                            "--background-mod-normal"
                        }))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .children(lines.into_iter().map(|line| {
                            div()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .text_color(color("--text-default"))
                                .child(line)
                        }))
                })
                .into_any_element(),
            divider(),
            heading(dc_intl::tr("Export")),
            row(
                dc_intl::tr("Export plugin settings"),
                dc_intl::t("plugins.export-about"),
                self.settings_stop(
                    div()
                        .id("mods-export-press")
                        .flex_none()
                        .rounded(px(8.))
                        .child(button("mods-export", dc_intl::tr("Export"), ButtonKind::Secondary)),
                    "mods-export",
                    8.,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.save_backup(cx))),
            ),
            div()
                .when_some(self.settings_extra.mods.exported.clone(), |this, path| {
                    this.mt(px(16.)).child(subtle(dc_intl::msg!("plugins.saved-to", path = path)))
                })
                .into_any_element(),
        ]
    }

    fn pick_backup(&mut self, cx: &mut Context<Self>) {
        let picked = super::super::native_dialog::open_paths(
            gpui::PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: None,
            },
            super::super::native_dialog::JSON_FILTERS,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let outcome = cx
                .background_executor()
                .spawn(async move { import_file(&path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.settings_extra.mods.outcome = Some(outcome);
                cx.notify();
            });
        })
        .detach();
    }

    fn save_backup(&mut self, cx: &mut Context<Self>) {
        let directory = crate::storage::home_dir().unwrap_or_default();
        let name = format!(
            "gravecord-plugins-{}.json",
            chrono::Local::now().format("%Y-%m-%d")
        );
        let body =
            serde_json::to_vec_pretty(&plugins::export(&plugins::snapshot())).unwrap_or_default();
        let chosen = super::super::native_dialog::save_path(
            &directory,
            Some(&name),
            super::super::native_dialog::JSON_FILTERS,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = chosen.await else {
                return;
            };
            let write_path = path.clone();
            let saved = cx
                .background_executor()
                .spawn(async move { std::fs::write(&write_path, body).is_ok() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if saved {
                    this.settings_extra.mods.exported = Some(path.display().to_string());
                } else {
                    this.show_app_toast(dc_intl::tr("The file could not be saved."), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `openPluginModal`: the Plugins page with the plugin's card unfolded.
    pub(in crate::ui) fn open_plugin_settings(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(def) = plugins::def(id) else {
            return;
        };
        self.open_settings_page("plugins", cx);
        self.settings_extra.mods.expanded.insert(def.id);
        self.plugin_fields_ready(def, cx);
        self.plugins_remeasure_card(def.id);
    }

    /// Turns one plugin on or off, with what has to follow at once.
    pub(in crate::ui) fn switch_plugin(&mut self, id: &str, on: bool) {
        plugins::update(|state| state.set_enabled(id, on));
        match id {
            "NoPendingCount" | "NoSystemBadge" => self.refresh_notification_badge(),
            // Its bar stands in the place of the app's own tabs and hides with them.
            "ChannelTabs" if on => self.show_tabs_for_plugin(),
            // The microphone opens or closes with the rule it takes away.
            "NoPushToTalk" => {
                self.sync_vad_permission();
            }
            _ => {}
        }
    }

    /// The harness's `plugin` step: `state`, `master on|off`, `on <id>`, `off <id>`, `set <id> <key> <json>`,
    /// `import <path>`, `fold <id>`.
    #[cfg(feature = "capture")]
    pub(crate) fn script_plugin(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        match words {
            ["state"] => plugins::snapshot().to_value().to_string(),
            ["master", switch @ ("on" | "off")] => {
                plugins::update(|state| state.master = *switch == "on");
                format!("master {switch}")
            }
            [switch @ ("on" | "off"), id] => match plugins::def(id) {
                Some(def) => {
                    self.switch_plugin(def.id, *switch == "on");
                    format!("{} {switch}", def.id)
                }
                None => format!("no plugin {id}"),
            },
            ["set", id, key, value @ ..] => {
                let text = value.join(" ");
                let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
                    return format!("cannot read {text}");
                };
                let mut stored = false;
                plugins::update(|state| stored = state.set_value(id, key, &value));
                if stored {
                    format!("{id}.{key} = {value}")
                } else {
                    format!("{id}.{key} cannot be {value}")
                }
            }
            // `all on|off`: every plugin's own switch, for the plugins-off check's states.
            ["all", switch @ ("on" | "off")] => {
                plugins::update(|state| {
                    for def in plugins::DEFS {
                        state.set_enabled(def.id, *switch == "on");
                    }
                });
                format!("all {switch}")
            }
            // `scramble`: every setting to a value other than its default (the last option, the top of the range,
            // the other side of a switch), so a check with the master off also has every setting changed.
            ["scramble"] => {
                plugins::update(|state| {
                    for def in plugins::DEFS {
                        for setting in def.settings {
                            state.set_value(def.id, setting.key, &setting.scrambled());
                        }
                    }
                });
                "scrambled".to_owned()
            }
            // `demo-connections`: the open DM's fetched profile gets three connected accounts, locally (for the
            // ShowConnections frames; nothing is sent).
            ["demo-connections"] => {
                let Some(user) = self
                    .current_dm()
                    .and_then(|dm| self.stores.dm_recipient(dm))
                    .map(|known| known.id)
                else {
                    return "demo-connections: no DM open".to_owned();
                };
                let key = format!("profile:{user}");
                let mut body = self.fetched.get(&key).cloned().unwrap_or_else(|| serde_json::json!({}));
                body["connected_accounts"] = serde_json::json!([
                    {"type": "github", "id": "1", "name": "octocat", "verified": true},
                    {"type": "steam", "id": "76561197960287930", "name": "gabelogannewell", "verified": true},
                    {"type": "xbox", "id": "x", "name": "Major Nelson", "verified": false}
                ]);
                self.fetched.insert(key, body);
                cx.notify();
                "demo-connections: 3 accounts".to_owned()
            }
            // `demo-reactors <message> <emoji>`: the reactors WhoReacted would have fetched for a reaction, locally: every
            // cached user, repeated to `count` (for its frames; nothing is sent).
            ["demo-reactors", message, emoji, count] => {
                let count: usize = count.parse().unwrap_or(3);
                let mut users: Vec<serde_json::Value> = self
                    .stores
                    .users
                    .values()
                    .filter(|user| !user.bot)
                    .map(|user| serde_json::json!({"id": user.id.to_string(), "username": user.username, "avatar": user.avatar}))
                    .collect();
                users.sort_by_key(|user| user["id"].as_str().unwrap_or_default().to_owned());
                let users: Vec<_> = users.iter().cycle().take(count).cloned().collect();
                let key = format!("plugin-who-reacted:{message}:{emoji}:0");
                self.requested.insert(key.clone());
                self.fetched.insert(key, serde_json::Value::Array(users));
                cx.notify();
                format!("demo-reactors: {count} on {message} {emoji}")
            }
            // `demo-user <id> <username>`: ValidUser's answer for a mentioned user arrives as `GET /users/<id>` would
            // bring it (for its frames when the network is out; the hover and request are logged by the plugin).
            ["demo-user", id, username] => {
                let key = format!("plugin-valid-user:{id}");
                self.requested.insert(key.clone());
                let body = serde_json::json!({"id": id, "username": username, "global_name": username});
                let ours = self.valid_user_fetched(&key, &body, cx);
                format!("demo-user: {id} {username} ({})", if ours { "merged" } else { "not ValidUser's" })
            }
            // `demo-translation <message> <text>`: Translate's and Translate+'s answers for a message, for their frames.
            ["demo-translation", message, text @ ..] => {
                let body = serde_json::json!({"ok": true, "src": "es", "text": text.join(" ")});
                self.translate_fetched(&format!("plugin-vctrans-rx:{message}"), &body, cx);
                self.translate_plus_fetched(&format!("plugin-translate-plus:{message}"), &body, cx);
                format!("demo-translation: {message}")
            }
            // `demo-favorite <emoji key>`: the emoji is made a favourite as the picker's star does (its settings write is
            // blocked in captures), for FavoriteEmojiFirst's frames.
            ["demo-favorite", key] => {
                self.toggle_favorite_emoji(key);
                cx.notify();
                format!("demo-favorite: {:?}", self.favorite_emoji_keys())
            }
            // `token <id> fake|clear`: a stand-in sign-in to a plugin's own service, in memory only
            // (`plugin_hooks/service_auth.rs`); nothing is sent.
            ["token", id, value @ ("fake" | "clear")] => self.script_service_token(id, *value == "fake", cx),
            // `image-file <key> <path>`: a picture from a local file under `key`, as if the network had brought it
            // (a capture-only stand-in for a plugin service's CDN, which the replay has not recorded).
            ["image-file", key, path @ ..] => match std::fs::read(path.join(" ")) {
                Ok(bytes) => {
                    let key = (*key).to_owned();
                    self.requested.insert(key.clone());
                    self.update(crate::net::Update::Image { key, bytes, source: None }, cx);
                    "image-file: delivered".to_owned()
                }
                Err(error) => format!("image-file: {error}"),
            },
            ["decor", "state"] => self.decor_state_line(),
            ["streaks", "state"] => self.streaks_state_line(),
            ["transcriber", rest @ ..] => self.transcriber_script(rest),
            ["decor", "open"] => {
                self.decor_script_open(cx);
                self.decor_state_line()
            }
            // `effects`: what the plugins did since the last `effects` (`plugins::note`), `{}` when nothing.
            ["effects"] => {
                let mut effects = plugins::effects();
                if plugins::clear_urls::rules_loaded() {
                    effects.insert("clearurls:rules-loaded".to_owned(), 1);
                }
                plugins::reset_effects();
                format!("effects {}", serde_json::to_string(&effects).unwrap_or_default())
            }
            ["fold", id] => match plugins::def(id) {
                Some(def) => {
                    self.settings_extra.mods.expanded.insert(def.id);
                    self.plugin_fields_ready(def, cx);
                    self.plugins_remeasure_card(def.id);
                    format!("{} unfolded", def.id)
                }
                None => format!("no plugin {id}"),
            },
            ["import", path @ ..] => {
                let outcome = import_file(std::path::Path::new(&path.join(" ")));
                let line = match &outcome {
                    Ok(report) => report_lines(report).join(" "),
                    Err(error) => error.clone(),
                };
                self.settings_extra.mods.outcome = Some(outcome);
                line
            }
            _ => "usage: plugin state | master on|off | on|off <id> | all on|off | scramble | effects | set <id> <key> <json> | fold <id> | import <path>"
                .to_owned(),
        }
    }
}

/// A setting is listed unless the original hides it while a switch of its plugin is off.
fn shown(def: &Def, setting: &plugins::Setting, state: &plugins::State) -> bool {
    plugins::SHOWN_WHEN
        .iter()
        .find(|(id, key, _)| *id == def.id && *key == setting.key)
        .is_none_or(|(id, _, switch)| state.value(id, switch) == serde_json::Value::Bool(true))
}

fn list_row_empty(fields: &[ListField], row: &serde_json::Value) -> bool {
    fields.iter().all(|field| match row.get(field.key) {
        None | Some(serde_json::Value::Null) => true,
        Some(value) => *value == field.kind.default_value(),
    })
}

fn list_rows_for_editor(
    fields: &[ListField],
    value: &serde_json::Value,
    trailing_empty: bool,
) -> (Vec<serde_json::Value>, usize) {
    let mut rows = value.as_array().cloned().unwrap_or_default();
    let stored_len = rows.len();
    if trailing_empty && rows.last().is_none_or(|row| !list_row_empty(fields, row)) {
        rows.push(serde_json::Value::Object(plugins::default_list_row(
            fields,
            &[],
        )));
    }
    (rows, stored_len)
}

fn list_row_updated(
    fields: &[ListField],
    stored: &[serde_json::Value],
    row_index: usize,
    field_key: &str,
    next: serde_json::Value,
) -> serde_json::Value {
    let mut rows = stored.to_vec();
    while rows.len() <= row_index {
        rows.push(serde_json::Value::Object(plugins::default_list_row(
            fields,
            &[],
        )));
    }
    let mut obj = rows[row_index]
        .as_object()
        .cloned()
        .unwrap_or_else(|| plugins::default_list_row(fields, &[]));
    obj.insert(field_key.to_owned(), next);
    rows[row_index] = serde_json::Value::Object(obj);
    serde_json::Value::Array(rows)
}

fn list_row_removed(stored: &[serde_json::Value], row_index: usize) -> Option<serde_json::Value> {
    if row_index >= stored.len() {
        return None;
    }
    let mut rows = stored.to_vec();
    rows.remove(row_index);
    Some(serde_json::Value::Array(rows))
}

fn list_row_title(
    fields: &[ListField],
    object_key: Option<&'static str>,
    entry: &serde_json::Value,
    row_index: usize,
    is_trailing_empty: bool,
) -> String {
    if let Some(key_name) = object_key
        && let Some(key_val) = entry.get(key_name)
    {
        if let Some(field) = fields.iter().find(|field| field.key == key_name)
            && let ListFieldKind::Select { options, .. } = field.kind
            && let Some((label, _)) = options.iter().find(|(_, lit)| lit.matches(key_val))
        {
            return option_text(label).to_string();
        }
        if let Some(text) = key_val.as_str()
            && !text.is_empty()
        {
            return text.to_owned();
        }
    }
    if let Some(name) = entry.get("name").and_then(serde_json::Value::as_str)
        && !name.is_empty()
    {
        return name.to_owned();
    }
    if is_trailing_empty {
        return dc_intl::tr("New row").to_owned();
    }
    dc_intl::msg!("plugins.row", number = row_index + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::Lit;

    #[test]
    fn list_editor_helpers_keep_an_empty_row_last_and_update_cleanly() {
        const SCOPES: &[(&str, Lit)] = &[("Mine", Lit::Str("mine")), ("All", Lit::Str("all"))];
        const FIELDS: &[ListField] = &[
            ListField {
                key: "find",
                label: "Find",
                description: "",
                kind: ListFieldKind::Text {
                    default: "",
                    max_len: 50,
                    placeholder: "Find",
                },
            },
            ListField {
                key: "scope",
                label: "Scope",
                description: "",
                kind: ListFieldKind::Select {
                    options: SCOPES,
                    default: 0,
                },
            },
        ];
        let (rows, stored_len) = list_rows_for_editor(FIELDS, &serde_json::json!([]), true);
        assert_eq!(stored_len, 0);
        assert_eq!(rows.len(), 1);
        assert!(list_row_empty(FIELDS, &rows[0]));

        let updated = list_row_updated(FIELDS, &[], 0, "find", serde_json::json!("brb"));
        assert_eq!(
            updated,
            serde_json::json!([{"find": "brb", "scope": "mine"}])
        );
        let (rows_after, stored_after) = list_rows_for_editor(FIELDS, &updated, true);
        assert_eq!(stored_after, 1);
        assert_eq!(rows_after.len(), 2);
        assert!(!list_row_empty(FIELDS, &rows_after[0]));
        assert!(list_row_empty(FIELDS, &rows_after[1]));

        let removed = list_row_removed(updated.as_array().unwrap(), 0).unwrap();
        assert_eq!(removed, serde_json::json!([]));
        assert_eq!(list_row_removed(updated.as_array().unwrap(), 1), None);
    }

    #[test]
    fn the_search_reads_names_descriptions_authors_tags_and_settings() {
        let local = plugins::def("HideUserPresence").unwrap();
        assert!(matches(local, "hide user presence"));
        assert!(matches(local, "HideUserPresence"));
        assert!(matches(local, "hidden users"));
        let def = plugins::def("MessageClickActions").unwrap();
        assert!(matches(def, ""));
        assert!(matches(def, "messageclick"));
        assert!(matches(def, "mca"));
        assert!(matches(def, "double-click"));
        assert!(matches(def, "direct messages"));
        assert!(matches(def, "chat"));
        assert!(!matches(def, "tracking"));

        let renamed = plugins::def("FixYoutubeEmbeds").unwrap();
        assert!(matches(renamed, "BetterYouTubeEmbeds"));
        assert!(matches(renamed, "better youtube embeds"));
        assert!(no_plugins_line("ForceOwnerCrown").starts_with("ForceOwnerCrown is built into"));
        assert!(no_plugins_line("zzzz").starts_with("No plugins"));

        let bf = plugins::def("BetterFolders").unwrap();
        assert!(matches(bf, "better folders"));
        assert!(matches(bf, "bf"));
    }

    /// The search finds a plugin by what its card says in the chosen language, and still by its English. The language
    /// is the whole process's, so the check runs in one of its own.
    #[test]
    fn the_search_reads_the_chosen_language() {
        const CHILD: &str = "GRAVECORD_TEST_PLUGIN_SEARCH_LANGUAGE";
        const NAME: &str = "the_search_reads_the_chosen_language";
        if std::env::var_os(CHILD).is_none() {
            let path = module_path!().split_once("::").unwrap().1;
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("{path}::{NAME}")])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && text.contains("1 passed"), "{text}");
            return;
        }
        let def = plugins::def("StickerBlocker").unwrap();
        assert!(!matches(def, "engellenen"));
        dc_intl::set_locale("tr");
        assert!(matches(def, "engellenen \u{e7}\u{131}kartmalar"));
        assert!(matches(def, "ENGELLENEN \u{c7}IKARTMALAR"));
        assert!(matches(def, "blocked stickers"));
        assert!(!matches(def, "g\u{f6}rev kutucuklar\u{131}"));
        assert!(reads("Any", "any"));
        dc_intl::set_locale(dc_intl::DEFAULT_LOCALE);
        assert!(!matches(def, "engellenen"));
        // Every description has a Turkish text of its own, so none is left in English.
        dc_intl::set_locale("tr");
        let left: Vec<&str> = plugins::DEFS
            .iter()
            .filter(|def| !def.description.is_empty() && dc_intl::tr(def.description) == def.description)
            .map(|def| def.id)
            .collect();
        assert_eq!(left, Vec::<&str>::new());
        // A word that Discord has in another sense stands in the registry as a key, and is found by both its texts.
        assert_eq!(plugins::word("word.delete-key"), "Delete");
        assert_eq!(option_text("word.watching"), "\u{130}zliyor");
        assert_eq!(plugins::word_in_english("word.watching"), "Watching");
        let bypass = plugins::def("BypassStatus").unwrap();
        assert!(matches(bypass, "guilds") && matches(bypass, "sunucular"));
        let labels = plugins::DEFS.iter().flat_map(|def| def.settings).flat_map(|setting| {
            let options = match &setting.kind {
                Kind::Select { options, .. } => *options,
                _ => &[],
            };
            options.iter().map(|(name, _)| *name).chain([setting.label])
        });
        for label in labels.filter(|label| plugins::is_word(label)) {
            assert_ne!(plugins::word_in_english(label), label);
            assert_ne!(plugins::word(label), "", "{label}");
        }
    }

    #[test]
    fn filter_plugins_handles_status_tags_and_favorites_sort() {
        let mut state = plugins::State::default();
        state.set_enabled("ClearURLs", true);
        state.set_favorite("ClearURLs", true);
        state.set_enabled("MessageClickActions", false);

        let favs = filter_plugins(&state, "", StatusFilter::Favorites, &[], |_| false);
        assert_eq!(
            favs.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec!["ClearURLs"]
        );

        let enabled = filter_plugins(&state, "", StatusFilter::Enabled, &[], |_| false);
        assert_eq!(enabled[0].id, "ClearURLs");
        assert!(!enabled.iter().any(|d| d.id == "MessageClickActions"));

        let disabled = filter_plugins(&state, "", StatusFilter::Disabled, &[], |_| false);
        assert!(disabled.iter().any(|d| d.id == "MessageClickActions"));
        assert!(!disabled.iter().any(|d| d.id == "ClearURLs"));

        let only_new = filter_plugins(&state, "", StatusFilter::New, &[], |id| {
            id == "MessageClickActions"
        });
        assert_eq!(
            only_new.iter().map(|d| d.id).collect::<Vec<_>>(),
            vec!["MessageClickActions"]
        );

        let equicord = filter_plugins(&state, "", StatusFilter::Equicord, &[], |_| false);
        assert!(!equicord.is_empty());
        assert!(equicord.iter().all(|d| d.origin == Origin::Equicord));

        let vencord = filter_plugins(&state, "", StatusFilter::Vencord, &[], |_| false);
        assert!(!vencord.is_empty());
        assert!(vencord.iter().all(|d| d.origin == Origin::Vencord));

        let multi_privacy = filter_plugins(
            &state,
            "",
            StatusFilter::All,
            &[PluginTag::Privacy, PluginTag::Utility],
            |_| false,
        );
        assert!(!multi_privacy.is_empty());
        assert!(multi_privacy.iter().all(|d| {
            let t = plugins::tags_for(d.id);
            t.contains(&PluginTag::Privacy) && t.contains(&PluginTag::Utility)
        }));
        assert_eq!(multi_privacy[0].id, "ClearURLs");

        state.set_favorite("AutoJumpToMessage", true);
        let multi_chat = filter_plugins(
            &state,
            "",
            StatusFilter::All,
            &[PluginTag::Chat, PluginTag::Utility],
            |_| false,
        );
        assert!(!multi_chat.is_empty());
        assert!(multi_chat.iter().all(|d| {
            let t = plugins::tags_for(d.id);
            t.contains(&PluginTag::Chat) && t.contains(&PluginTag::Utility)
        }));
        assert_eq!(multi_chat[0].id, "AutoJumpToMessage");
    }

    #[test]
    fn new_plugin_tracker_seeds_first_launch_and_expires_after_48_hours() {
        let ids = ["Alpha", "Beta", "Gamma"];
        let (seeded, first_new) = compute_new_plugins(&ids, None, 1_000_000);
        assert!(first_new.is_empty());
        assert_eq!(seeded["Alpha"], 1_000_000);

        let ids_with_delta = ["Alpha", "Beta", "Gamma", "Delta"];
        let (updated, second_new) = compute_new_plugins(
            &ids_with_delta,
            Some(&seeded),
            1_000_000 + NEW_PLUGIN_WINDOW_SECS + 1,
        );
        assert_eq!(second_new, HashSet::from(["Delta".to_owned()]));

        let (_, expired_new) = compute_new_plugins(
            &ids_with_delta,
            Some(&updated),
            1_000_000 + NEW_PLUGIN_WINDOW_SECS * 2 + 2,
        );
        assert!(expired_new.is_empty());
    }

    #[test]
    fn the_report_names_what_was_kept_and_skipped() {
        let report = Report {
            ported: vec!["ClearURLs"],
            turned_on: 1,
            kept: vec!["A".to_owned(), "B".to_owned()],
            kept_off: 3,
            built_in: vec!["ForceOwnerCrown".to_owned(), "NoTrack".to_owned()],
            invalid: vec![],
            skipped: vec!["Quick CSS and themes"],
            voice_totals: Some(serde_json::json!({"7": 1, "8": 2})),
            pinned_categories: Some(serde_json::json!({"11": [{}, {}], "12": [{}]})),
            folder_icons: Some(serde_json::json!({"31": {}})),
            edited_users: Some(serde_json::json!({"7": {}, "8": {}})),
        };
        assert_eq!(
            report_lines(&report),
            vec![
                "Imported 1 plugin (1 turned on).",
                "2 plugins it turns on are not built in yet. Their settings are kept and apply once they are built in.",
                "Built into gravecord, no plugin needed: ForceOwnerCrown, NoTrack.",
                "VoiceStats: voice time with 2 people.",
                "PinDMs: 3 categories.",
                "CustomFolderIcons: the icons of 1 folder.",
                "EditUsers: 2 people.",
                "Not imported: Quick CSS and themes.",
            ]
        );
    }

    #[test]
    fn plugins_master_switch_keeps_individual_switches_and_list_heights_stable() {
        let mut state = plugins::State::default();
        let before = state.enabled_count();
        state.set_enabled("ClearURLs", true);
        assert_eq!(state.enabled_count(), before + 1);
        assert!(state.master);

        state.master = false;
        // Individual switch stays recorded and list stays readable for when master is turned back on.
        assert!(state.enabled("ClearURLs"));
        assert!(!state.is_on("ClearURLs"));
        let shown = filter_plugins(&state, "", StatusFilter::All, &[], |_| false);
        assert!(!shown.is_empty());
        let heights = plugin_item_heights(&shown, &HashSet::new(), false);
        assert_eq!(heights.len(), 1 + shown.len());
        assert!(heights[0] > 200.);
    }
}
