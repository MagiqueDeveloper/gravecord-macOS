//! ChannelTabs (`src/equicordplugins/channelTabs/...`, GPL-3.0-or-later):
//! browser-style channel/DM tabs bar, bookmark bar with folders, keyboard shortcuts, and persistence.

use super::super::context_menu::{Act, Entry, Row, Target};
use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, color, icon};
use super::action_chip;
use crate::plugins::State;
use crate::plugins::channel_tabs::{
    BookmarkNode, PersistedTab, SavedTabsData, StartupMode, TabBarPosition, is_bookmarked,
    matches_keybind, parse_saved_data, should_replace_current_tab, toggle_bookmark_channel,
};
use dc_state::Id;
use gpui::{
    AnyElement, Context, FontWeight, Image, InteractiveElement, IntoElement, Keystroke,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Point, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, img, prelude::*, px,
};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const ID: &str = "ChannelTabs";
const STORAGE_KEY: &str = "plugin-channel-tabs-data";
/// How many closed tabs "Reopen Closed Tab" remembers.
const CLOSED_KEPT: usize = 20;

#[derive(Clone, Debug)]
pub(in crate::ui) struct Cfg {
    pub on_startup: StartupMode,
    pub show_status_indicators: bool,
    pub show_bookmark_bar: bool,
    pub bookmark_notification_dot: bool,
    pub persist_unread_fallback: bool,
    pub wider_tabs_and_bookmarks: bool,
    pub tab_width_scale: f32,
    pub tab_height_scale: f32,
    pub switch_to_existing_tab: bool,
    pub create_new_tab_if_not_exists: bool,
    pub enable_rapid_navigation: bool,
    pub rapid_navigation_threshold: f64,
    pub tab_bar_position: TabBarPosition,
    pub enable_number_key_switching: bool,
    pub number_key_switch_count: usize,
    pub enable_close_tab_shortcut: bool,
    pub enable_new_tab_shortcut: bool,
    pub enable_tab_cycle_shortcut: bool,
    pub close_tab_keybind: String,
    pub new_tab_keybind: String,
    pub cycle_tab_forward_keybind: String,
    pub cycle_tab_backward_keybind: String,
    pub show_tab_numbers: bool,
    pub tab_number_right: bool,
    pub anim_hover: bool,
    pub anim_selection: bool,
    pub anim_drag_drop: bool,
    pub anim_enter_exit: bool,
    pub anim_icon_pop: bool,
    pub anim_close_rotation: bool,
    pub anim_plus_pulse: bool,
    pub anim_mention_glow: bool,
    pub anim_compact_expand: bool,
    pub anim_selected_border: bool,
    pub anim_selected_bg: bool,
    pub anim_tab_shadows: bool,
    pub anim_tab_positioning: bool,
    pub anim_resize_handle: bool,
    pub compact_auto_expand_selected: bool,
    pub compact_auto_expand_on_hover: bool,
    pub open_in_new_tab_auto_switch: bool,
    pub bookmarks_independent: bool,
    pub show_resize_handle: bool,
    pub open_new_tabs_compact: bool,
    pub new_tab_inline: bool,
    pub one_tab_per_server: bool,
    pub max_open_tabs: usize,
    pub pinned_as_icons: bool,
}

#[derive(Clone, Debug)]
struct TabItem {
    id: u64,
    guild_id: Option<Id>,
    channel_id: Id,
    pinned: bool,
    compact: bool,
    cached_unread: u32,
    cached_mention: bool,
}

#[derive(Default)]
struct CtState {
    initialized_for: Option<Id>,
    next_id: u64,
    tabs: Vec<TabItem>,
    active_tab_id: Option<u64>,
    closed_history: Vec<TabItem>,
    bookmarks: Vec<BookmarkNode>,
    preset_tabs: Vec<PersistedTab>,
    last_nav_ms: u64,
    last_observed_channel: Option<(Option<Id>, Id)>,
    /// The next channel comes from the switcher of the plus button: it gets a tab of its own.
    next_in_new_tab: bool,
}

/// Which tabs a row of the tab's menu closes. The ones that close several leave the pinned tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Close {
    One,
    Others,
    Right,
    Left,
}

impl Close {
    /// Whether the tab at `index` closes when the menu is that of the tab at `clicked`.
    fn takes(self, clicked: usize, index: usize, tab: &TabItem) -> bool {
        match self {
            Close::One => index == clicked,
            Close::Others => index != clicked && !tab.pinned,
            Close::Right => index > clicked && !tab.pinned,
            Close::Left => index < clicked && !tab.pinned,
        }
    }
}

/// The pinned tabs always stand before the others, in the list and in the bar.
impl CtState {
    fn position(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn pinned_count(&self) -> usize {
        self.tabs.iter().take_while(|tab| tab.pinned).count()
    }

    fn add(&mut self, guild_id: Option<Id>, channel_id: Id, cfg: &Cfg) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.tabs.push(TabItem {
            id,
            guild_id,
            channel_id,
            pinned: false,
            compact: cfg.open_new_tabs_compact,
            cached_unread: 0,
            cached_mention: false,
        });
        id
    }

    /// Drops a tab when the limit of open tabs is reached: never a pinned one, and the selected one only when the
    /// new tab takes its place (`selecting`).
    fn make_room(&mut self, cfg: &Cfg, selecting: bool) {
        if cfg.max_open_tabs == 0 || self.tabs.len() < cfg.max_open_tabs {
            return;
        }
        let active = self.active_tab_id;
        let spare = self
            .tabs
            .iter()
            .position(|tab| !tab.pinned && Some(tab.id) != active)
            .or_else(|| {
                selecting
                    .then(|| self.tabs.iter().position(|tab| !tab.pinned))
                    .flatten()
            });
        if let Some(index) = spare {
            self.tabs.remove(index);
        }
    }

    /// Opens a tab for the channel, or takes the one it has. Whether that tab is now the selected one.
    fn open(&mut self, guild: Option<Id>, channel: Id, cfg: &Cfg, select: bool) -> bool {
        let known = self
            .tabs
            .iter()
            .find(|tab| tab.channel_id == channel)
            .map(|tab| tab.id);
        let id = known.unwrap_or_else(|| {
            self.make_room(cfg, select);
            self.add(guild, channel, cfg)
        });
        if select {
            self.active_tab_id = Some(id);
        }
        select
    }

    /// The window went to another channel. The selected tab takes it, except a pinned tab, which keeps its own: the
    /// channel's tab is selected then, a new one when it has none. Whether the tabs changed.
    fn follow(&mut self, guild: Option<Id>, channel: Id, cfg: &Cfg, now: u64) -> bool {
        if self.last_observed_channel == Some((guild, channel)) {
            return false;
        }
        self.last_observed_channel = Some((guild, channel));
        let asked = std::mem::take(&mut self.next_in_new_tab);
        if self.tabs.is_empty() {
            let id = self.add(guild, channel, cfg);
            self.active_tab_id = Some(id);
            return true;
        }
        let rapid = should_replace_current_tab(
            cfg.enable_rapid_navigation,
            now,
            self.last_nav_ms,
            cfg.rapid_navigation_threshold,
        );
        self.last_nav_ms = now;
        let active = self.active_tab_id.and_then(|id| self.position(id));
        if let Some(index) = active
            && self.tabs[index].channel_id == channel
        {
            self.tabs[index].guild_id = guild;
            return true;
        }
        let on_pinned = active.is_some_and(|index| self.tabs[index].pinned);
        // A channel with a pinned tab goes to that tab, so that no second tab shows it.
        let known = self.tabs.iter().find(|tab| {
            tab.channel_id == channel && (tab.pinned || on_pinned || asked || cfg.switch_to_existing_tab)
        });
        if let Some(id) = known.map(|tab| tab.id) {
            self.active_tab_id = Some(id);
            return true;
        }
        if cfg.one_tab_per_server
            && !asked
            && guild.is_some()
            && let Some(tab) = self
                .tabs
                .iter_mut()
                .find(|tab| !tab.pinned && tab.guild_id == guild)
        {
            tab.channel_id = channel;
            self.active_tab_id = Some(tab.id);
            return true;
        }
        if on_pinned || asked || (cfg.create_new_tab_if_not_exists && !rapid) {
            self.make_room(cfg, true);
            let id = self.add(guild, channel, cfg);
            self.active_tab_id = Some(id);
            return true;
        }
        if let Some(index) = active {
            self.tabs[index].guild_id = guild;
            self.tabs[index].channel_id = channel;
            return true;
        }
        false
    }

    /// Whether the menu's row would close anything.
    fn can_close(&self, id: u64, how: Close) -> bool {
        self.tabs.len() > 1
            && self.position(id).is_some_and(|clicked| {
                self.tabs
                    .iter()
                    .enumerate()
                    .any(|(index, tab)| how.takes(clicked, index, tab))
            })
    }

    /// Closes tabs, never the last one. The tab to show when the selected one went.
    fn close(&mut self, id: u64, how: Close) -> Option<TabItem> {
        if !self.can_close(id, how) {
            return None;
        }
        let clicked = self.position(id)?;
        let (gone, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.tabs)
            .into_iter()
            .enumerate()
            .partition(|(index, tab)| how.takes(clicked, *index, tab));
        self.tabs = kept.into_iter().map(|(_, tab)| tab).collect();
        // The leftmost of them is the first to be reopened.
        self.closed_history
            .extend(gone.into_iter().rev().map(|(_, tab)| tab));
        let extra = self.closed_history.len().saturating_sub(CLOSED_KEPT);
        self.closed_history.drain(..extra);
        let active = self.active_tab_id?;
        if self.position(active).is_some() {
            return None;
        }
        let next = self
            .position(id)
            .unwrap_or_else(|| clicked.min(self.tabs.len().saturating_sub(1)));
        let next = self.tabs.get(next).cloned();
        self.active_tab_id = next.as_ref().map(|tab| tab.id);
        next
    }

    /// Brings back the tab closed last and selects it.
    fn reopen(&mut self, cfg: &Cfg) -> Option<TabItem> {
        let closed = self.closed_history.pop()?;
        let known = self
            .tabs
            .iter()
            .find(|tab| tab.channel_id == closed.channel_id)
            .cloned();
        let tab = known.unwrap_or_else(|| {
            self.make_room(cfg, true);
            let index = if closed.pinned {
                self.pinned_count()
            } else {
                self.tabs.len()
            };
            self.tabs.insert(index, closed.clone());
            closed
        });
        self.active_tab_id = Some(tab.id);
        Some(tab)
    }

    /// A pinned tab goes to the end of the pinned ones, an unpinned one to the start of the others.
    fn toggle_pin(&mut self, id: u64) {
        if let Some(index) = self.position(id) {
            let mut tab = self.tabs.remove(index);
            tab.pinned = !tab.pinned;
            let index = self.pinned_count();
            self.tabs.insert(index, tab);
        }
    }

    /// A tab dropped on another takes its place (`moveDraggedTabs`), without leaving its side of the pinned ones.
    fn reorder(&mut self, id: u64, target: u64) -> bool {
        let (Some(from), Some(to)) = (self.position(id), self.position(target)) else {
            return false;
        };
        if from == to {
            return false;
        }
        let tab = self.tabs.remove(from);
        let pinned = self.pinned_count();
        let to = if tab.pinned {
            to.min(pinned)
        } else {
            to.max(pinned)
        };
        self.tabs.insert(to, tab);
        true
    }
}

thread_local! {
    static STATE: RefCell<CtState> = RefCell::new(CtState::default());
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn read_in(state: &State) -> Option<Cfg> {
    if !state.is_on(ID) {
        return None;
    }
    let flag = |k: &str| state.value(ID, k) == Value::Bool(true);
    let key = |k: &str| state.value(ID, k);
    Some(Cfg {
        on_startup: StartupMode::parse(key("onStartup").as_str().unwrap_or("nothing")),
        show_status_indicators: flag("showStatusIndicators"),
        show_bookmark_bar: flag("showBookmarkBar"),
        bookmark_notification_dot: flag("bookmarkNotificationDot"),
        persist_unread_fallback: flag("persistUnreadCountFallback"),
        wider_tabs_and_bookmarks: flag("widerTabsAndBookmarks"),
        tab_width_scale: key("tabWidthScale").as_f64().unwrap_or(100.0) as f32,
        tab_height_scale: key("tabHeightScale").as_f64().unwrap_or(100.0) as f32,
        switch_to_existing_tab: flag("switchToExistingTab"),
        create_new_tab_if_not_exists: flag("createNewTabIfNotExists"),
        enable_rapid_navigation: flag("enableRapidNavigation"),
        rapid_navigation_threshold: key("rapidNavigationThreshold").as_f64().unwrap_or(3.0),
        tab_bar_position: TabBarPosition::parse(key("tabBarPosition").as_str().unwrap_or("top")),
        enable_number_key_switching: flag("enableNumberKeySwitching"),
        number_key_switch_count: (key("numberKeySwitchCount").as_f64().unwrap_or(3.0) as usize)
            .clamp(1, 9),
        enable_close_tab_shortcut: flag("enableCloseTabShortcut"),
        enable_new_tab_shortcut: flag("enableNewTabShortcut"),
        enable_tab_cycle_shortcut: flag("enableTabCycleShortcut"),
        close_tab_keybind: key("closeTabKeybind")
            .as_str()
            .unwrap_or("CTRL+W")
            .to_owned(),
        new_tab_keybind: key("newTabKeybind").as_str().unwrap_or("CTRL+T").to_owned(),
        cycle_tab_forward_keybind: key("cycleTabForwardKeybind")
            .as_str()
            .unwrap_or("CTRL+TAB")
            .to_owned(),
        cycle_tab_backward_keybind: key("cycleTabBackwardKeybind")
            .as_str()
            .unwrap_or("CTRL+SHIFT+TAB")
            .to_owned(),
        show_tab_numbers: flag("showTabNumbers"),
        tab_number_right: key("tabNumberPosition").as_str() == Some("right"),
        anim_hover: flag("animationHover"),
        anim_selection: flag("animationSelection"),
        anim_drag_drop: flag("animationDragDrop"),
        anim_enter_exit: flag("animationEnterExit"),
        anim_icon_pop: flag("animationIconPop"),
        anim_close_rotation: flag("animationCloseRotation"),
        anim_plus_pulse: flag("animationPlusPulse"),
        anim_mention_glow: flag("animationMentionGlow"),
        anim_compact_expand: flag("animationCompactExpand"),
        anim_selected_border: flag("animationSelectedBorder"),
        anim_selected_bg: flag("animationSelectedBackground"),
        anim_tab_shadows: flag("animationTabShadows"),
        anim_tab_positioning: flag("animationTabPositioning"),
        anim_resize_handle: flag("animationResizeHandle"),
        compact_auto_expand_selected: flag("compactAutoExpandSelected"),
        compact_auto_expand_on_hover: flag("compactAutoExpandOnHover"),
        open_in_new_tab_auto_switch: flag("openInNewTabAutoSwitch"),
        bookmarks_independent: flag("bookmarksIndependentFromTabs"),
        show_resize_handle: flag("showResizeHandle"),
        open_new_tabs_compact: flag("openNewTabsInCompactMode"),
        new_tab_inline: flag("newTabButtonBehavior"),
        one_tab_per_server: flag("oneTabPerServer"),
        max_open_tabs: key("maxOpenTabs").as_f64().unwrap_or(0.0) as usize,
        pinned_as_icons: flag("pinnedTabsAsIcons"),
    })
}

pub(in crate::ui) fn config() -> Option<Cfg> {
    if crate::plugins::bypassed() {
        return None;
    }
    (*crate::plugins::kept(read_in)).clone()
}

fn save_to_storage(account_id: Id) {
    if cfg!(test) {
        return;
    }
    let data = STATE.with(|c| {
        let st = c.borrow();
        SavedTabsData {
            tabs: st
                .tabs
                .iter()
                .map(|t| PersistedTab {
                    guild_id: t.guild_id,
                    channel_id: t.channel_id,
                    pinned: t.pinned,
                    compact: t.compact,
                })
                .collect(),
            preset_tabs: st.preset_tabs.clone(),
            bookmarks: st.bookmarks.clone(),
        }
    });
    let mut root = crate::storage::get(STORAGE_KEY).unwrap_or_else(|| json!({}));
    if !root.is_object() {
        root = json!({});
    }
    if let Ok(val) = serde_json::to_value(data) {
        root[account_id.to_string()] = val;
        crate::storage::set(STORAGE_KEY, root);
    }
}

fn ensure_loaded(account_id: Id, cfg: &Cfg) {
    STATE.with(|c| {
        let mut st = c.borrow_mut();
        if st.initialized_for == Some(account_id) {
            return;
        }
        st.initialized_for = Some(account_id);
        let saved = if cfg!(test) {
            SavedTabsData::default()
        } else {
            crate::storage::get(STORAGE_KEY)
                .and_then(|v| v.get(account_id.to_string()).map(parse_saved_data))
                .unwrap_or_default()
        };
        st.bookmarks = saved.bookmarks;
        st.preset_tabs = saved.preset_tabs;
        let seed = match cfg.on_startup {
            StartupMode::Remember => &saved.tabs,
            StartupMode::Preset => &st.preset_tabs.clone(),
            StartupMode::Nothing => &Vec::new(),
        };
        st.tabs.clear();
        for p in seed {
            st.next_id += 1;
            let id = st.next_id;
            st.tabs.push(TabItem {
                id,
                guild_id: p.guild_id,
                channel_id: p.channel_id,
                pinned: p.pinned,
                compact: p.compact,
                cached_unread: 0,
                cached_mention: false,
            });
        }
        st.tabs.sort_by_key(|tab| !tab.pinned);
        st.active_tab_id = st.tabs.first().map(|t| t.id);
    });
}

pub(in crate::ui) fn open_channel_in_new_tab(
    account_id: Id,
    guild_id: Option<Id>,
    channel_id: Id,
    force_switch: bool,
) -> bool {
    let Some(cfg) = config() else {
        return false;
    };
    ensure_loaded(account_id, &cfg);
    let select = cfg.open_in_new_tab_auto_switch || force_switch;
    let switched = STATE.with(|c| c.borrow_mut().open(guild_id, channel_id, &cfg, select));
    save_to_storage(account_id);
    switched
}

/// The channel the window goes to next gets a tab of its own, or the one it has.
pub(in crate::ui) fn next_channel_in_new_tab() {
    if config().is_some() {
        STATE.with(|c| c.borrow_mut().next_in_new_tab = true);
    }
}

/// Whether the bar shows the channel, in a tab or a bookmark, and with it whether the channel has unread messages.
pub(in crate::ui) fn shows_channel(channel: Id) -> bool {
    crate::plugins::with(|plugins| plugins.master && plugins.enabled(ID))
        && STATE.with(|c| {
            let st = c.borrow();
            st.tabs.iter().any(|tab| tab.channel_id == channel)
                || is_bookmarked(&st.bookmarks, channel)
        })
}

/// The channel's own name, which a bookmark keeps.
fn channel_label(root: &Root, guild_id: Option<Id>, channel_id: Id) -> String {
    if let Some(guild) = guild_id.and_then(|id| root.stores.guild(id)) {
        let channel = guild.channels.iter().find(|c| c.id == channel_id);
        let thread = || guild.threads.iter().find(|t| t.id == channel_id);
        return channel
            .map(|channel| channel.name.clone())
            .or_else(|| thread().map(|thread| thread.name.clone()))
            .unwrap_or_else(|| dc_intl::tr("Channel").to_owned());
    }
    if let Some(dm) = root
        .stores
        .private_channels
        .iter()
        .find(|d| d.id == channel_id)
    {
        if dm.kind == 3 {
            return dm.name.clone().unwrap_or_else(|| dc_intl::tr("Group DM").to_owned());
        }
        return root
            .stores
            .dm_recipient(dm)
            .map_or(dc_intl::tr("Direct Message"), |user| user.display_name())
            .to_owned();
    }
    dc_intl::tr("Channel").to_owned()
}

/// A tab's picture: the server's icon or its letters, the person's avatar or the group's icon, and a glyph while
/// there is none.
#[derive(Clone)]
enum Picture {
    Image(Arc<Image>),
    Letters(SharedString),
    Glyph(&'static str),
}

impl Picture {
    fn draw(&self, side: f32) -> gpui::Div {
        let disc = div().size(px(side)).flex_none().rounded_full();
        match self {
            Picture::Image(image) => disc.child(
                img(image.clone())
                    .size(px(side))
                    .rounded_full()
                    .into_any_element(),
            ),
            Picture::Letters(letters) => disc
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .bg(color("--background-mod-strong"))
                .whitespace_nowrap()
                .text_size(px(super::super::channel_guild_icon::acronym_size(
                    letters.chars().count(),
                ) * side
                    / 32.))
                .line_height(px(side))
                .font_weight(FontWeight(600.))
                .text_color(color("--text-default"))
                .child(crate::emoji_font::name(letters.clone())),
            Picture::Glyph(name) => disc.flex().items_center().justify_center().child(icon(
                name,
                (side * 0.7).round(),
                "--channels-default",
            )),
        }
    }
}

/// What a tab shows of its channel.
struct Look {
    name: SharedString,
    server: Option<String>,
    picture: Picture,
    /// The channel type's glyph, after a server's icon.
    glyph: Option<&'static str>,
    /// The person's status.
    status: Option<String>,
}

/// The dragged tab.
struct DragTab(u64);

/// What follows the pointer while a tab is dragged: its picture, and its name unless the tab shows none.
struct DragPicture {
    picture: Picture,
    side: f32,
    name: Option<SharedString>,
}

impl gpui::Render for DragPicture {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let name = self.name.clone().map(|name| {
            div()
                .truncate()
                .text_size(px(12.))
                .text_color(color("--text-default"))
                .child(crate::emoji_font::name(name))
        });
        div()
            .max_w(px(190.))
            .flex()
            .items_center()
            .gap(px(6.))
            .when(name.is_some(), |card| {
                card.px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .bg(color("--background-base-low"))
            })
            .child(self.picture.draw(self.side))
            .children(name)
    }
}

/// The sizes every tab of the bar shares.
struct Sizes {
    height: f32,
    width: f32,
}

fn bookmark_bar_row(cfg: &Cfg) -> Entry {
    Entry::Row(Row::new(Act::PluginBookmarkBar, dc_intl::tr("Bookmark Bar")).check(cfg.show_bookmark_bar))
}

impl Root {
    fn channel_tabs_sync_current(&self, cfg: &Cfg) {
        let Some(account_id) = self.stores.current_user.as_ref().map(|u| u.id) else {
            return;
        };
        ensure_loaded(account_id, cfg);
        let Some(ch) = self.channel else {
            return;
        };
        let guild = self.guild;
        let changed = STATE.with(|c| c.borrow_mut().follow(guild, ch, cfg, now_ms()));
        if changed {
            save_to_storage(account_id);
        }
    }

    fn channel_tabs_save(&self) {
        if let Some(account) = self.stores.current_user.as_ref().map(|user| user.id) {
            save_to_storage(account);
        }
    }

    /// Goes to the channel of a tab that was just selected.
    fn channel_tabs_show(&mut self, tab: &TabItem) {
        STATE.with(|c| {
            c.borrow_mut().last_observed_channel = Some((tab.guild_id, tab.channel_id));
        });
        self.returning_to_a_tab(|this| {
            if let Some(guild) = tab.guild_id {
                this.select(guild, Some(tab.channel_id));
            } else {
                this.select_home(Some(tab.channel_id));
            }
        });
        self.request_images();
    }

    fn channel_tabs_switch_to(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let target = STATE.with(|c| {
            let mut st = c.borrow_mut();
            let tab = st.tabs.iter().find(|t| t.id == tab_id)?.clone();
            st.active_tab_id = Some(tab.id);
            Some(tab)
        });
        if let Some(tab) = target {
            self.channel_tabs_show(&tab);
            cx.notify();
        }
    }

    pub(in crate::ui) fn channel_tabs_close_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.channel_tabs_close(tab_id, Close::One, cx);
    }

    fn channel_tabs_close(&mut self, tab_id: u64, how: Close, cx: &mut Context<Self>) {
        let next = STATE.with(|c| c.borrow_mut().close(tab_id, how));
        self.channel_tabs_save();
        if let Some(tab) = next {
            self.channel_tabs_show(&tab);
        }
        cx.notify();
    }

    /// The right-click menu of a tab (`TabContextMenu` of `ContextMenus.tsx`), with the pin, which the original does
    /// not have.
    pub(in crate::ui) fn channel_tab_menu(&self, tab_id: u64) -> Vec<Entry> {
        let Some(cfg) = config() else {
            return Vec::new();
        };
        STATE.with(|c| {
            let st = c.borrow();
            let Some(tab) = st.tabs.iter().find(|tab| tab.id == tab_id) else {
                return Vec::new();
            };
            let mut out = vec![
                Entry::Row(
                    Row::new(Act::MarkRead, dc_intl::tr("Mark As Read"))
                        .disabled(!self.has_unread_or_mentions(tab.channel_id)),
                ),
                Entry::Row(Row::new(
                    Act::PinChannelTab,
                    dc_intl::t(if tab.pinned { "LvKSA8" } else { "Aiucjd" }),
                )),
                Entry::Row(
                    Row::new(Act::PluginTabCompact, dc_intl::tr("Compact"))
                        .check(tab.compact)
                        // A pinned tab that is an icon has no wider form.
                        .disabled(tab.pinned && cfg.pinned_as_icons),
                ),
            ];
            if st.tabs.len() > 1 {
                out.push(Entry::Separator);
                out.push(Entry::Row(Row::new(
                    Act::CloseChannelTab,
                    dc_intl::t("In6PEK"),
                )));
                for (act, label, how) in [
                    (
                        Act::CloseOtherChannelTabs,
                        dc_intl::tr("Close Other Tabs"),
                        Close::Others,
                    ),
                    (
                        Act::CloseChannelTabsRight,
                        dc_intl::tr("Close Tabs to the Right"),
                        Close::Right,
                    ),
                    (
                        Act::PluginTabsCloseLeft,
                        dc_intl::tr("Close Tabs to the Left"),
                        Close::Left,
                    ),
                ] {
                    out.push(Entry::Row(
                        Row::new(act, label).disabled(!st.can_close(tab_id, how)),
                    ));
                }
                out.push(Entry::Row(
                    Row::new(Act::PluginTabReopen, dc_intl::tr("Reopen Closed Tab"))
                        .disabled(st.closed_history.is_empty()),
                ));
            }
            out.push(Entry::Separator);
            out.push(bookmark_bar_row(&cfg));
            out
        })
    }

    /// The right-click menu of the bar itself (`BasicContextMenu`).
    pub(in crate::ui) fn channel_tab_bar_menu(&self) -> Vec<Entry> {
        config().iter().map(bookmark_bar_row).collect()
    }

    /// The right-click menu of a bookmark (`BookmarkContextMenu`), without the rows of its dialogs.
    pub(in crate::ui) fn channel_tab_bookmark_menu(&self, channel: Id) -> Vec<Entry> {
        let Some(cfg) = config() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if cfg.bookmark_notification_dot {
            out.push(Entry::Row(
                Row::new(Act::MarkRead, dc_intl::tr("Mark As Read"))
                    .disabled(!self.has_unread_or_mentions(channel)),
            ));
        }
        out.extend([
            Entry::Row(Row::new(Act::OpenInNewTab, dc_intl::t("5Qo0S6"))),
            Entry::Separator,
            Entry::Row(Row::new(Act::PluginBookmarkDelete, dc_intl::tr("Delete Bookmark"))),
            Entry::Separator,
            bookmark_bar_row(&cfg),
        ]);
        out
    }

    /// Runs a row of the three menus.
    pub(in crate::ui) fn channel_tabs_menu_run(
        &mut self,
        act: Act,
        target: Target,
        cx: &mut Context<Self>,
    ) {
        match (act, target) {
            (Act::PluginBookmarkBar, _) => crate::plugins::update(|plugins| {
                let shown = plugins.value(ID, "showBookmarkBar") == Value::Bool(true);
                plugins.set_value(ID, "showBookmarkBar", &Value::Bool(!shown));
            }),
            (Act::MarkRead, Target::PluginTabBookmark(channel)) => self.mark_channel_read(channel),
            (Act::OpenInNewTab, Target::PluginTabBookmark(channel)) => {
                let guild = self.guild_of_channel(channel);
                if let Some(account) = self.stores.current_user.as_ref().map(|user| user.id)
                    && open_channel_in_new_tab(account, guild, channel, false)
                {
                    let active = STATE.with(|c| c.borrow().active_tab_id);
                    if let Some(id) = active {
                        self.channel_tabs_switch_to(id, cx);
                    }
                }
            }
            (Act::PluginBookmarkDelete, Target::PluginTabBookmark(channel)) => {
                STATE.with(|c| {
                    let mut st = c.borrow_mut();
                    if is_bookmarked(&st.bookmarks, channel) {
                        toggle_bookmark_channel(&mut st.bookmarks, channel, None, String::new());
                    }
                });
                self.channel_tabs_save();
            }
            (_, Target::PluginTab(id)) => match act {
                Act::MarkRead => {
                    let channel = STATE.with(|c| {
                        let st = c.borrow();
                        st.position(id).map(|index| st.tabs[index].channel_id)
                    });
                    if let Some(channel) = channel {
                        self.mark_channel_read(channel);
                    }
                }
                Act::PinChannelTab => {
                    STATE.with(|c| c.borrow_mut().toggle_pin(id));
                    self.channel_tabs_save();
                }
                Act::PluginTabCompact => {
                    STATE.with(|c| {
                        if let Some(tab) = c.borrow_mut().tabs.iter_mut().find(|tab| tab.id == id) {
                            tab.compact = !tab.compact;
                        }
                    });
                    self.channel_tabs_save();
                }
                Act::CloseChannelTab => self.channel_tabs_close(id, Close::One, cx),
                Act::CloseOtherChannelTabs => self.channel_tabs_close(id, Close::Others, cx),
                Act::CloseChannelTabsRight => self.channel_tabs_close(id, Close::Right, cx),
                Act::PluginTabsCloseLeft => self.channel_tabs_close(id, Close::Left, cx),
                Act::PluginTabReopen => {
                    let tab = config().and_then(|cfg| STATE.with(|c| c.borrow_mut().reopen(&cfg)));
                    self.channel_tabs_save();
                    if let Some(tab) = tab {
                        self.channel_tabs_show(&tab);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    pub(in crate::ui) fn channel_tabs_close_active_if_multiple(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.desktop_tabs_enabled {
            return false;
        }
        let Some(cfg) = config() else {
            return false;
        };
        if !cfg.enable_close_tab_shortcut {
            return false;
        }
        let active = STATE.with(|c| {
            let st = c.borrow();
            (st.tabs.len() > 1).then_some(st.active_tab_id).flatten()
        });
        if let Some(active) = active {
            crate::plugins::note(ID);
            self.channel_tabs_close_tab(active, cx);
            return true;
        }
        false
    }

    pub(in crate::ui) fn channel_tabs_key(
        &mut self,
        ks: &Keystroke,
        blocked: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.desktop_tabs_enabled || blocked {
            return false;
        }
        let Some(cfg) = config() else {
            return false;
        };
        let m = &ks.modifiers;
        if cfg.enable_close_tab_shortcut
            && matches_keybind(
                m.control,
                m.shift,
                m.alt,
                m.platform,
                &ks.key,
                &cfg.close_tab_keybind,
            )
            && let Some(active) = STATE.with(|c| c.borrow().active_tab_id)
        {
            crate::plugins::note(ID);
            self.channel_tabs_close_tab(active, cx);
            return true;
        }
        if cfg.enable_new_tab_shortcut
            && matches_keybind(
                m.control,
                m.shift,
                m.alt,
                m.platform,
                &ks.key,
                &cfg.new_tab_keybind,
            )
            && let (Some(acc), Some(ch)) = (
                self.stores.current_user.as_ref().map(|u| u.id),
                self.channel,
            )
        {
            crate::plugins::note(ID);
            open_channel_in_new_tab(acc, self.guild, ch, true);
            cx.notify();
            return true;
        }
        if cfg.enable_tab_cycle_shortcut {
            let forward = matches_keybind(
                m.control,
                m.shift,
                m.alt,
                m.platform,
                &ks.key,
                &cfg.cycle_tab_forward_keybind,
            );
            let backward = matches_keybind(
                m.control,
                m.shift,
                m.alt,
                m.platform,
                &ks.key,
                &cfg.cycle_tab_backward_keybind,
            );
            if forward || backward {
                let target = STATE.with(|c| {
                    let st = c.borrow();
                    if st.tabs.len() <= 1 {
                        return None;
                    }
                    let pos = st
                        .tabs
                        .iter()
                        .position(|t| Some(t.id) == st.active_tab_id)
                        .unwrap_or(0);
                    let next_idx = if forward {
                        (pos + 1) % st.tabs.len()
                    } else if pos == 0 {
                        st.tabs.len() - 1
                    } else {
                        pos - 1
                    };
                    st.tabs.get(next_idx).map(|t| t.id)
                });
                if let Some(tid) = target {
                    crate::plugins::note(ID);
                    self.channel_tabs_switch_to(tid, cx);
                    return true;
                }
            }
        }
        let num_mod = if cfg!(target_os = "macos") {
            m.platform && !m.control
        } else {
            m.control && !m.platform
        };
        if cfg.enable_number_key_switching
            && num_mod
            && !m.alt
            && !m.shift
            && ks.key.len() == 1
            && let Some(digit) = ks.key.chars().next().and_then(|c| c.to_digit(10))
        {
            let idx = digit as usize;
            if idx >= 1 && idx <= cfg.number_key_switch_count {
                let target = STATE.with(|c| c.borrow().tabs.get(idx - 1).map(|t| t.id));
                if let Some(tid) = target {
                    crate::plugins::note(ID);
                    self.channel_tabs_switch_to(tid, cx);
                    return true;
                }
            }
        }
        false
    }

    /// Whether names in the bar would give something away: the account shares its screen, or Streamer Mode hides
    /// personal information.
    fn channel_tab_names_concealed(&self) -> bool {
        self.own_stream_active() || self.streamer_hides_personal()
    }

    fn channel_tab_look(
        &self,
        guild: Option<Id>,
        channel: Id,
        cfg: &Cfg,
        cx: &mut Context<Self>,
    ) -> Look {
        let mut picture = |(key, url): (String, String), glyph: &'static str| {
            if let Some(image) = self.images.get(&key) {
                return Picture::Image(image.clone());
            }
            self.want_image(key, url, cx);
            Picture::Glyph(glyph)
        };
        let label = || SharedString::from(channel_label(self, guild, channel));
        if let Some(guild) = guild.and_then(|id| self.stores.guild(id)) {
            return Look {
                name: label(),
                server: Some(guild.name.clone()),
                picture: self
                    .images
                    .get(&format!("guild:{}", guild.id))
                    .cloned()
                    .map_or_else(
                        || Picture::Letters(guild.acronym().into()),
                        Picture::Image,
                    ),
                glyph: Some(super::super::desktop_tabs::channel_glyph(guild, channel)),
                status: None,
            };
        }
        let dm = self
            .stores
            .private_channels
            .iter()
            .find(|dm| dm.id == channel);
        if let Some(group) = dm.filter(|dm| dm.kind == 3) {
            return Look {
                name: self.private_channel_name(group).into(),
                server: None,
                picture: picture(super::super::unread_dms::group_icon(group), "members"),
                glyph: None,
                status: None,
            };
        }
        if let Some(user) = dm.and_then(|dm| self.stores.dm_recipient(dm)) {
            return Look {
                name: self.dm_display_name(user).into(),
                server: None,
                picture: picture(super::super::avatar_source(user), "friends_header"),
                glyph: None,
                status: cfg
                    .show_status_indicators
                    .then(|| self.display_status(user.id, None)),
            };
        }
        Look {
            name: label(),
            server: None,
            picture: Picture::Glyph("header_hash"),
            glyph: None,
            status: None,
        }
    }

    /// The picture at `side`, with the person's status on it in a hole of the colour behind the tab.
    fn channel_tab_picture(look: &Look, side: f32, behind: &'static str) -> gpui::Div {
        let dot = (side / 3.).round();
        div()
            .relative()
            .size(px(side))
            .flex_none()
            .child(look.picture.draw(side))
            .children(
                look.status
                    .as_deref()
                    .map(|status| super::super::status_dot_sized(status, behind, dot, 2.)),
            )
    }

    /// What every tab answers to: a click, a middle click, the menu and a drag to another place in the bar.
    fn channel_tab_actions(
        &self,
        tab: Stateful<gpui::Div>,
        id: u64,
        dragged: (Picture, f32, Option<SharedString>),
        cfg: &Cfg,
        cx: &mut Context<Self>,
    ) -> Stateful<gpui::Div> {
        let (picture, side, name) = dragged;
        tab.debug_selector(move || format!("channel-tab-{id}"))
            .flex_none()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.channel_tabs_switch_to(id, cx);
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.channel_tabs_close_tab(id, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_context_menu(Target::PluginTab(id), event.position, cx);
                }),
            )
            .on_drag(DragTab(id), move |_, _: Point<Pixels>, _, cx| {
                cx.new(|_| DragPicture {
                    picture: picture.clone(),
                    side,
                    name: name.clone(),
                })
            })
            .when(cfg.anim_drag_drop, |tab| {
                tab.drag_over::<DragTab>(|style, _, _, _| style.opacity(0.6))
            })
            .on_drop(cx.listener(move |this, drag: &DragTab, _, cx| {
                if STATE.with(|c| c.borrow_mut().reorder(drag.0, id)) {
                    this.channel_tabs_save();
                    cx.notify();
                }
            }))
    }

    /// Not in Equicord: a pinned tab that is its picture alone and no wider, with the unread dot or the mention
    /// count on it.
    fn channel_tab_icon(
        &self,
        tab: &TabItem,
        selected: bool,
        sizes: &Sizes,
        cfg: &Cfg,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const BEHIND: &str = "--background-base-lowest";
        let id = tab.id;
        let look = self.channel_tab_look(tab.guild_id, tab.channel_id, cfg, cx);
        // Two pixels above and below hold what stands out of the picture.
        let side = sizes.height - 4.;
        let mark = div()
            .absolute()
            .top(px(-2.))
            .right(px(-2.))
            .rounded_full()
            .border_2()
            .border_color(color(BEHIND));
        let mark = if tab.cached_unread > 0 {
            Some(
                mark.debug_selector(move || format!("channel-tab-count-{id}"))
                    .min_w(px(16.))
                    .h(px(16.))
                    .px(px(2.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(color("--status-danger"))
                    .text_size(px(9.))
                    .line_height(px(12.))
                    .font_weight(FontWeight(700.))
                    .text_color(color("--white"))
                    .child(if tab.cached_unread > 99 {
                        "99+".to_owned()
                    } else {
                        tab.cached_unread.to_string()
                    }),
            )
        } else if self.has_unread_or_mentions(tab.channel_id) {
            Some(
                mark.debug_selector(move || format!("channel-tab-unread-{id}"))
                    .size(px(12.))
                    .bg(color("--text-strong")),
            )
        } else {
            None
        };
        let element = div()
            .id(SharedString::from(format!("channel-tab-{id}")))
            .relative()
            .size(px(side))
            .when(cfg.anim_hover, |tab| tab.hover(|style| style.opacity(0.8)))
            .child(Self::channel_tab_picture(&look, side, BEHIND))
            .when(selected, |tab| {
                tab.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .rounded_full()
                        .border_2()
                        .border_color(color("--brand-500")),
                )
            })
            .children(mark);
        let dragged = (look.picture.clone(), side, None);
        let element = self.channel_tab_actions(element, id, dragged, cfg, cx);
        let key = format!("channel-tab-tip-{id}");
        if self.channel_tab_names_concealed() {
            // The box `with_tip` puts round the tab, which here only takes down a tooltip opened before.
            return div()
                .id(SharedString::from(format!("tip-{key}")))
                .relative()
                .flex_none()
                .child(element)
                .on_hover(cx.listener(move |this, _: &bool, _, cx| {
                    if this.tip.as_ref().is_some_and(|tip| tip.key() == key) {
                        this.tip = None;
                        cx.notify();
                    }
                }))
                .into_any_element();
        }
        let text = match &look.server {
            Some(server) => format!("{} ({server})", look.name),
            None => look.name.to_string(),
        };
        let below = if cfg.tab_bar_position == TabBarPosition::Top {
            Side::Bottom
        } else {
            Side::Top
        };
        let tip = Tip::body(Body::Text(text.into()), below);
        self.with_tip(key, tip, element, cx).into_any_element()
    }

    fn channel_tab(
        &self,
        index: usize,
        tab: &TabItem,
        selected: bool,
        sizes: &Sizes,
        cfg: &Cfg,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = tab.id;
        let look = self.channel_tab_look(tab.guild_id, tab.channel_id, cfg, cx);
        let side = (sizes.height - 8.).clamp(12., 24.);
        let compact = tab.compact && !(selected && cfg.compact_auto_expand_selected);
        let full = sizes.width;
        let width = if compact { (side + 16.).max(36.) } else { full };
        let expand_hover = compact && cfg.compact_auto_expand_on_hover;
        let tint_hover = cfg.anim_hover;
        let mut number = cfg.show_tab_numbers.then(|| {
            div()
                .text_size(px(10.))
                .text_color(color("--text-muted"))
                .child(format!("{}", index + 1))
        });
        let glow = tab.cached_mention && cfg.anim_mention_glow;
        let background = if selected && cfg.anim_selected_bg {
            "--background-surface-high"
        } else {
            "--background-base-lower"
        };
        let close = (!tab.pinned && !compact).then(|| {
            div()
                .id(SharedString::from(format!("tab-close-{id}")))
                .size(px(16.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .hover(|s| s.bg(color("--background-mod-strong")))
                .child(icon("clips_close", 10., "--text-muted"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.channel_tabs_close_tab(id, cx);
                }))
        });
        let element = div()
            .id(SharedString::from(format!("channel-tab-{id}")))
            .h(px(sizes.height))
            .w(px(width))
            .px(px(8.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(6.))
            .bg(color(background))
            .when((selected && cfg.anim_selected_border) || glow, |d| {
                d.border_1().border_color(color(if glow {
                    "--status-danger"
                } else {
                    "--border-subtle"
                }))
            })
            .when(expand_hover || tint_hover, |d| {
                d.hover(|mut style| {
                    if expand_hover {
                        style = style.w(px(full));
                    }
                    if tint_hover {
                        style = style.bg(color("--background-mod-subtle"));
                    }
                    style
                })
            })
            .when(!cfg.tab_number_right, |row| row.children(number.take()))
            .child(
                Self::channel_tab_picture(&look, side, background)
                    .debug_selector(move || format!("channel-tab-picture-{id}")),
            )
            // A compact tab that widens under the pointer has no room for the name until then.
            .when(!compact || expand_hover, |row| {
                row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .children(
                            look.glyph
                                .map(|glyph| icon(glyph, 14., "--channels-default").flex_none()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(12.))
                                .font_weight(FontWeight(if selected { 600. } else { 500. }))
                                .text_color(color(if selected {
                                    "--text-strong"
                                } else {
                                    "--text-default"
                                }))
                                .child(crate::emoji_font::name(look.name.clone())),
                        ),
                )
            })
            .when(cfg.tab_number_right, |row| row.children(number.take()))
            .when(tab.cached_unread > 0 && !compact, |row| {
                row.child(
                    div()
                        .px(px(4.))
                        .rounded(px(8.))
                        .bg(color("--status-danger"))
                        .text_size(px(10.))
                        .font_weight(FontWeight(700.))
                        .text_color(color("--white"))
                        .child(format!("{}", tab.cached_unread)),
                )
            })
            .children(close);
        let dragged = (look.picture.clone(), side, Some(look.name.clone()));
        self.channel_tab_actions(element, id, dragged, cfg, cx)
            .into_any_element()
    }

    pub(in crate::ui) fn channel_tabs_bar(
        &self,
        is_top: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.desktop_tabs_enabled {
            return None;
        }
        let cfg = config()?;
        let want_top = cfg.tab_bar_position == TabBarPosition::Top;
        if is_top != want_top {
            return None;
        }
        crate::plugins::note(ID);
        self.channel_tabs_sync_current(&cfg);

        let (mut tabs, active_id, bookmarks) = STATE.with(|c| {
            let st = c.borrow();
            (st.tabs.clone(), st.active_tab_id, st.bookmarks.clone())
        });
        let tab_h = (28.0 * (cfg.tab_height_scale.clamp(60.0, 200.0) / 100.0)).round();
        let base_w = if cfg.wider_tabs_and_bookmarks {
            190.0
        } else {
            150.0
        };
        let tab_w = (base_w * (cfg.tab_width_scale.clamp(50.0, 200.0) / 100.0)).round();
        let _extra_styles = (
            cfg.anim_hover,
            cfg.anim_selection,
            cfg.anim_drag_drop,
            cfg.anim_enter_exit,
            cfg.anim_icon_pop,
            cfg.anim_close_rotation,
            cfg.anim_plus_pulse,
            cfg.anim_mention_glow,
            cfg.anim_compact_expand,
            cfg.anim_selected_border,
            cfg.anim_selected_bg,
            cfg.anim_tab_shadows,
            cfg.anim_tab_positioning,
            cfg.anim_resize_handle,
        );

        let cur_bookmarked = self.channel.is_some_and(|ch| is_bookmarked(&bookmarks, ch));
        let cur_ch = self.channel;
        let cur_guild = self.guild;
        let acc_id = self.stores.current_user.as_ref().map(|u| u.id);

        for tab in &mut tabs {
            let unread =
                u32::try_from(self.stores.read_states.mentions(tab.channel_id)).unwrap_or(u32::MAX);
            if unread > 0 || !cfg.persist_unread_fallback {
                tab.cached_unread = unread;
                tab.cached_mention = unread > 0;
            }
        }

        let mut new_tab_slot = Some(
            div()
                .id("channel-tabs-new")
                .h(px(tab_h))
                .w(px(26.))
                .rounded(px(6.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(color("--background-mod-subtle")))
                .child(icon("plus_small", 14., "--interactive-icon-default"))
                .debug_selector(|| "channel-tabs-new".to_owned())
                // As the built-in bar's own picker (module 716099): what is chosen gets a tab of its own.
                .on_click(cx.listener(|this, _, window, cx| this.open_quick_switcher_for_new_tab(window, cx))),
        );

        let resize_controls = cfg.show_resize_handle.then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .child(
                    div()
                        .id("ct-width-dec")
                        .px(px(4.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(color("--text-muted"))
                        .child("-")
                        .on_click(cx.listener(|_, _, _, cx| {
                            let cur = crate::plugins::with(|s| {
                                s.value(ID, "tabWidthScale").as_f64().unwrap_or(100.0)
                            });
                            crate::plugins::update(|s| {
                                s.set_value(
                                    ID,
                                    "tabWidthScale",
                                    &Value::from((cur - 10.0).max(50.0)),
                                );
                            });
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .id("ct-width-inc")
                        .px(px(4.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(color("--text-muted"))
                        .child("+")
                        .on_click(cx.listener(|_, _, _, cx| {
                            let cur = crate::plugins::with(|s| {
                                s.value(ID, "tabWidthScale").as_f64().unwrap_or(100.0)
                            });
                            crate::plugins::update(|s| {
                                s.set_value(
                                    ID,
                                    "tabWidthScale",
                                    &Value::from((cur + 10.0).min(200.0)),
                                );
                            });
                            cx.notify();
                        })),
                )
        });

        let sizes = Sizes {
            height: tab_h,
            width: tab_w,
        };
        let pinned = tabs.iter().take_while(|tab| tab.pinned).count();
        let mut drawn = Vec::with_capacity(tabs.len() + 1);
        for (index, tab) in tabs.iter().enumerate() {
            if cfg.pinned_as_icons && index == pinned && pinned > 0 {
                drawn.push(
                    div()
                        .debug_selector(|| "channel-tabs-divider".into())
                        .flex_none()
                        .w(px(1.))
                        .h(px(tab_h - 8.))
                        .bg(color("--border-subtle"))
                        .into_any_element(),
                );
            }
            let selected = Some(tab.id) == active_id;
            drawn.push(if tab.pinned && cfg.pinned_as_icons {
                self.channel_tab_icon(tab, selected, &sizes, &cfg, cx)
            } else {
                self.channel_tab(index, tab, selected, &sizes, &cfg, cx)
            });
        }

        let bar = div()
            .id("channel-tabs-container")
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_context_menu(Target::PluginTabBar, event.position, cx);
                }),
            )
            .w_full()
            .bg(color("--background-base-lowest"))
            .border_b_1()
            .border_color(color("--background-mod-subtle"))
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(8.))
                    .py(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id("channel-tabs-strip")
                            .flex_1()
                            .min_w(px(0.))
                            .min_h(px(tab_h))
                            .overflow_x_scroll()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .children(drawn)
                            .when(cfg.new_tab_inline, |strip| {
                                strip.children(new_tab_slot.take())
                            }),
                    )
                    .when(!cfg.new_tab_inline, |row| row.children(new_tab_slot.take()))
                    .children(resize_controls),
            )
            .when(cfg.show_bookmark_bar, |container| {
                container.child(
                    div()
                        .w_full()
                        .px(px(8.))
                        .pb(px(4.))
                        .pt(px(2.))
                        .border_t_1()
                        .border_color(color("--background-mod-subtle"))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .id("ct-bookmark-toggle")
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .hover(|s| s.bg(color("--background-mod-subtle")))
                                .child(icon(
                                    if cur_bookmarked {
                                        "clips_star"
                                    } else {
                                        "clips_star_outline"
                                    },
                                    13.,
                                    if cur_bookmarked {
                                        "--text-link"
                                    } else {
                                        "--interactive-icon-default"
                                    },
                                ))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let (Some(acc), Some(ch)) = (acc_id, cur_ch) {
                                        let label = channel_label(this, cur_guild, ch);
                                        STATE.with(|c| {
                                            toggle_bookmark_channel(
                                                &mut c.borrow_mut().bookmarks,
                                                ch,
                                                cur_guild,
                                                label,
                                            );
                                        });
                                        save_to_storage(acc);
                                        cx.notify();
                                    }
                                })),
                        )
                        .children(bookmarks.iter().enumerate().filter_map(|(bi, node)| {
                            let BookmarkNode::Single(bm) = node else {
                                return None;
                            };
                            let bch = bm.channel_id;
                            let bg = bm.guild_id;
                            let look = self.channel_tab_look(bg, bch, &cfg, cx);
                            let mark = cfg.bookmark_notification_dot;
                            let mentions = if mark { self.stores.read_states.mentions(bch) } else { 0 };
                            let unread = mark && mentions == 0 && self.has_unread_or_mentions(bch);
                            let indep = cfg.bookmarks_independent;
                            Some(
                                div()
                                    .id(SharedString::from(format!("ct-bm-{bi}")))
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .bg(color("--background-base-lower"))
                                    .hover(|s| s.bg(color("--background-mod-subtle")))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            let target = Target::PluginTabBookmark(bch);
                                            this.open_context_menu(target, event.position, cx);
                                        }),
                                    )
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .text_size(px(11.))
                                    .text_color(color("--text-default"))
                                    // `BookmarkIcon`: the server's or the person's picture at 16px.
                                    .child(
                                        Self::channel_tab_picture(&look, 16., "--background-base-lower")
                                            .debug_selector(move || format!("ct-bm-picture-{bch}")),
                                    )
                                    .child(crate::emoji_font::name(bm.name.clone()))
                                    .when(mentions > 0, |row| {
                                        row.child(
                                            div()
                                                .debug_selector(move || format!("ct-bm-count-{bch}"))
                                                .min_w(px(14.))
                                                .px(px(4.))
                                                .rounded(px(8.))
                                                .flex()
                                                .justify_center()
                                                .bg(color("--status-danger"))
                                                .text_size(px(10.))
                                                .font_weight(FontWeight(700.))
                                                .text_color(color("--white"))
                                                .child(if mentions > 99 {
                                                    "99+".to_owned()
                                                } else {
                                                    mentions.to_string()
                                                }),
                                        )
                                    })
                                    .when(unread, |row| {
                                        row.child(
                                            div()
                                                .debug_selector(move || format!("ct-bm-unread-{bch}"))
                                                .size(px(6.))
                                                .rounded_full()
                                                .bg(color("--text-strong")),
                                        )
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(gid) = bg {
                                            this.select(gid, Some(bch));
                                        } else {
                                            this.select_home(Some(bch));
                                        }
                                        if !indep && let Some(acc) = acc_id {
                                            open_channel_in_new_tab(acc, bg, bch, true);
                                        }
                                        cx.notify();
                                    })),
                            )
                        })),
                )
            });

        Some(bar.into_any_element())
    }

    pub(in crate::ui) fn channel_tabs_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let acc = self.stores.current_user.as_ref().map(|u| u.id);
        let (tab_count, preset_count, bm_count) = STATE.with(|c| {
            let st = c.borrow();
            (st.tabs.len(), st.preset_tabs.len(), st.bookmarks.len())
        });
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(color("--text-muted"))
                    .child(dc_intl::msg!("plugin.channel-tabs.open-tab-s-saved-preset-tab", tabs = tab_count, presets = preset_count, bookmarks = bm_count)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        action_chip("ct-save-preset", dc_intl::tr("Save Current Tabs as Preset"), true, false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                STATE.with(|c| {
                                    let mut st = c.borrow_mut();
                                    st.preset_tabs = st
                                        .tabs
                                        .iter()
                                        .map(|t| PersistedTab {
                                            guild_id: t.guild_id,
                                            channel_id: t.channel_id,
                                            pinned: t.pinned,
                                            compact: t.compact,
                                        })
                                        .collect();
                                });
                                if let Some(a) = acc {
                                    save_to_storage(a);
                                }
                                this.show_success_toast(dc_intl::tr("Saved startup tab preset.").to_owned(), cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        action_chip("ct-clear-preset", dc_intl::tr("Clear Preset"), false, false).on_click(
                            cx.listener(move |this, _, _, cx| {
                                STATE.with(|c| c.borrow_mut().preset_tabs.clear());
                                if let Some(a) = acc {
                                    save_to_storage(a);
                                }
                                this.show_success_toast(dc_intl::tr("Cleared startup tab preset.").to_owned(), cx);
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_returns_none_and_defaults_match() {
        assert!(read_in(&State::default()).is_none());
        let cfg = cfg(|_| {});
        assert_eq!(cfg.on_startup, StartupMode::Nothing);
        assert!(cfg.show_bookmark_bar);
        assert_eq!(cfg.close_tab_keybind, "CTRL+W");
        assert_eq!(cfg.number_key_switch_count, 3);
        assert!(!cfg.pinned_as_icons);
    }

    fn cfg(change: impl FnOnce(&mut Cfg)) -> Cfg {
        let mut s = State::default();
        s.set_enabled(ID, true);
        let mut cfg = read_in(&s).unwrap();
        change(&mut cfg);
        cfg
    }

    /// Tabs of server 1 for channels 11, 12 and so on, the first `pinned` of them pinned and the first selected.
    fn tabs(pinned: usize, count: u64) -> CtState {
        let cfg = cfg(|_| {});
        let mut st = CtState::default();
        for channel in 0..count {
            st.add(Some(1), 11 + channel, &cfg);
        }
        for tab in st.tabs.iter_mut().take(pinned) {
            tab.pinned = true;
        }
        st.active_tab_id = Some(1);
        st.last_observed_channel = Some((Some(1), 11));
        st
    }

    fn channels(st: &CtState) -> Vec<Id> {
        st.tabs.iter().map(|tab| tab.channel_id).collect()
    }

    fn active(st: &CtState) -> Option<Id> {
        let index = st.position(st.active_tab_id?)?;
        Some(st.tabs[index].channel_id)
    }

    #[test]
    fn a_pinned_tab_keeps_its_channel_whatever_the_other_settings_say() {
        let changes: [fn(&mut Cfg); 5] = [
            |_| {},
            |cfg| cfg.one_tab_per_server = true,
            |cfg| cfg.create_new_tab_if_not_exists = true,
            |cfg| {
                cfg.create_new_tab_if_not_exists = true;
                cfg.enable_rapid_navigation = true;
            },
            |cfg| cfg.max_open_tabs = 1,
        ];
        for change in changes {
            let cfg = cfg(change);
            let mut st = tabs(1, 1);
            st.last_nav_ms = 1_000;
            assert!(st.follow(Some(1), 20, &cfg, 1_100));
            assert_eq!(channels(&st), [11, 20]);
            assert_eq!(active(&st), Some(20));
            assert!(st.tabs[0].pinned && !st.tabs[1].pinned);
            // Back to the pinned channel: its own tab, and no second one.
            assert!(st.follow(Some(1), 11, &cfg, 1_200));
            assert_eq!(channels(&st), [11, 20]);
            assert_eq!(active(&st), Some(11));
            // Forward again: the tab it had opened.
            assert!(st.follow(Some(1), 20, &cfg, 1_300));
            assert_eq!(channels(&st), [11, 20]);
            assert_eq!(active(&st), Some(20));
        }
    }

    #[test]
    fn an_unpinned_tab_takes_the_next_channel() {
        let cfg = cfg(|_| {});
        let mut st = tabs(0, 2);
        assert!(!st.follow(Some(1), 11, &cfg, 1), "the channel is the same");
        assert!(st.follow(None, 30, &cfg, 1));
        assert_eq!(channels(&st), [30, 12]);
        assert_eq!(st.tabs[0].guild_id, None);
    }

    #[test]
    fn a_channel_picked_for_a_new_tab_leaves_the_selected_one() {
        for change in [(|_| {}) as fn(&mut Cfg), |cfg| cfg.one_tab_per_server = true] {
            let cfg = cfg(change);
            let mut st = tabs(0, 2);
            st.next_in_new_tab = true;
            assert!(!st.follow(Some(1), 11, &cfg, 1), "the window is still where it was");
            assert!(st.follow(Some(1), 30, &cfg, 1));
            assert_eq!(channels(&st), [11, 12, 30]);
            assert_eq!(active(&st), Some(30));
            // Once: the next one goes into the selected tab again.
            assert!(st.follow(None, 31, &cfg, 1));
            assert_eq!(channels(&st).len(), 3);
            // One that has a tab gets no second one.
            st.next_in_new_tab = true;
            assert!(st.follow(Some(1), 12, &cfg, 1));
            assert_eq!(channels(&st).len(), 3);
            assert_eq!(active(&st), Some(12));
        }
    }

    #[test]
    fn the_limit_of_open_tabs_never_costs_a_pinned_one() {
        let cfg = cfg(|cfg| cfg.max_open_tabs = 2);
        let mut st = tabs(2, 2);
        assert!(st.open(Some(1), 20, &cfg, true));
        assert_eq!(channels(&st), [11, 12, 20]);
        assert!(st.open(Some(1), 21, &cfg, true));
        assert_eq!(channels(&st), [11, 12, 21], "the unpinned one makes room");
        assert!(!st.open(Some(1), 22, &cfg, false));
        assert_eq!(active(&st), Some(21), "the tab on screen stays");
    }

    #[test]
    fn pinned_tabs_stand_first_and_a_drag_does_not_mix_them() {
        let mut st = tabs(1, 4);
        st.toggle_pin(3);
        assert_eq!(channels(&st), [11, 13, 12, 14]);
        assert_eq!(st.pinned_count(), 2);
        assert!(st.reorder(1, 3));
        assert_eq!(channels(&st), [13, 11, 12, 14]);
        assert!(st.reorder(3, 4), "a pinned tab dropped past the pinned ones");
        assert_eq!(channels(&st), [11, 13, 12, 14]);
        assert!(st.reorder(4, 1), "and another tab dropped among them");
        assert_eq!(channels(&st), [11, 13, 14, 12]);
        assert!(!st.reorder(4, 4));
        st.toggle_pin(1);
        assert_eq!(channels(&st), [13, 11, 14, 12]);
        assert_eq!(st.pinned_count(), 1);
    }

    #[test]
    fn closing_several_leaves_the_pinned_ones_and_reopening_brings_them_back() {
        let cfg = cfg(|_| {});
        let mut st = tabs(1, 5);
        st.active_tab_id = Some(5);
        assert!(!st.can_close(1, Close::Left));
        assert!(!st.can_close(5, Close::Right));
        assert!(!st.can_close(2, Close::Left), "only a pinned tab is there");
        // The selected tab goes, so the one of the menu is shown.
        assert_eq!(st.close(3, Close::Right).map(|tab| tab.id), Some(3));
        assert_eq!(channels(&st), [11, 12, 13]);
        assert!(st.close(3, Close::Others).is_none(), "still on screen");
        assert_eq!(channels(&st), [11, 13]);
        assert_eq!(st.reopen(&cfg).map(|tab| tab.channel_id), Some(12));
        assert_eq!(st.reopen(&cfg).map(|tab| tab.channel_id), Some(14));
        assert_eq!(channels(&st), [11, 13, 12, 14]);
        assert_eq!(active(&st), Some(14));
        assert_eq!(st.close(4, Close::One).map(|tab| tab.channel_id), Some(12));
        assert_eq!(st.close(2, Close::Left).map(|tab| tab.id), None);
        assert_eq!(channels(&st), [11, 12]);
        st.close(1, Close::One);
        assert_eq!(channels(&st), [12]);
        assert!(st.close(2, Close::One).is_none());
        assert_eq!(channels(&st), [12], "the last tab stays");
        // The pinned tab comes back pinned, before the others.
        st.reopen(&cfg);
        assert_eq!(channels(&st), [11, 12]);
        assert!(st.tabs[0].pinned);
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use gpui::{Bounds, Entity, Modifiers, TestAppContext, VisualTestContext, point};

    const ME: Id = 910_341;
    const FRIEND: Id = 910_342;
    const GUILD: Id = 100;
    const OTHER: Id = 300;
    const GENERAL: Id = 101;
    const SECOND: Id = 102;
    const FORUM: Id = 103;
    const POST: Id = 104;
    const ELSEWHERE: Id = 301;
    const DM: Id = 200;
    const GROUP: Id = 210;

    /// A window with the plugin on, for this test's thread alone, showing the first server's first channel.
    fn run(
        settings: &'static [(&'static str, bool)],
        test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static,
    ) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(move || {
                crate::plugins::update_on_this_thread(|plugins| {
                    plugins.set_enabled(ID, true);
                    for (key, on) in settings {
                        assert!(plugins.set_value(ID, key, &Value::Bool(*on)));
                    }
                });
                let mut app = TestAppContext::single();
                super::super::super::motion::force_reduced(Some(true));
                let (requests, _queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                root.update(cx, |root, cx| {
                    root.stores.drafts = dc_state::draft::DraftStore::initialize(None, None);
                    root.stores.dispatch("READY", &ready());
                    root.ready = true;
                    root.set_desktop_tabs_enabled(true, cx);
                    root.select(GUILD, Some(GENERAL));
                    cx.notify();
                });
                cx.run_until_parked();
                test(&root, cx);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn ready() -> Value {
        let text = |id: Id, kind: u64, name: &str| json!({"id": id.to_string(), "type": kind, "name": name});
        let member = json!({"user": {"id": ME.to_string(), "username": "me"}, "roles": []});
        let friend = json!({"id": FRIEND.to_string(), "username": "friend", "global_name": "A Friend"});
        json!({
            "user": {"id": ME.to_string(), "username": "me"},
            "guilds": [
                {
                    "id": GUILD.to_string(),
                    "properties": {"name": "First Server", "owner_id": "2"},
                    "joined_at": "2020-01-01T00:00:00Z",
                    "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "3072"}],
                    "channels": [text(GENERAL, 0, "general"), text(SECOND, 0, "second"),
                        text(FORUM, 15, "forum")],
                    "threads": [{"id": POST.to_string(), "guild_id": GUILD.to_string(),
                        "parent_id": FORUM.to_string(), "type": 11, "name": "a post",
                        "thread_metadata": {"archived": false}}],
                    "members": [member],
                },
                {
                    "id": OTHER.to_string(),
                    "properties": {"name": "Other", "owner_id": "2"},
                    "joined_at": "2020-01-01T00:00:00Z",
                    "roles": [{"id": OTHER.to_string(), "name": "@everyone", "permissions": "3072"}],
                    "channels": [text(ELSEWHERE, 0, "elsewhere")],
                    "members": [member],
                },
            ],
            "private_channels": [
                {"id": DM.to_string(), "type": 1, "recipients": [friend]},
                {"id": GROUP.to_string(), "type": 3, "name": "the group", "recipients": [friend]},
            ],
            "read_state": {"entries": []},
            "user_settings_proto": "",
        })
    }

    /// The tabs in the order of the bar: the channel, and whether it is pinned.
    fn tabs() -> Vec<(Id, bool)> {
        STATE.with(|c| {
            let st = c.borrow();
            st.tabs.iter().map(|tab| (tab.channel_id, tab.pinned)).collect()
        })
    }

    fn selected() -> Option<Id> {
        STATE.with(|c| {
            let st = c.borrow();
            let index = st.position(st.active_tab_id?)?;
            Some(st.tabs[index].channel_id)
        })
    }

    fn tab_of(channel: Id) -> u64 {
        STATE.with(|c| {
            let st = c.borrow();
            let tab = st.tabs.iter().find(|tab| tab.channel_id == channel);
            tab.expect("a tab of the channel").id
        })
    }

    /// Where an element of the bar was drawn.
    fn drawn(cx: &mut VisualTestContext, name: String) -> Option<Bounds<Pixels>> {
        cx.debug_bounds(name.leak())
    }

    fn tab_bounds(cx: &mut VisualTestContext, channel: Id) -> Bounds<Pixels> {
        drawn(cx, format!("channel-tab-{}", tab_of(channel))).expect("the tab is drawn")
    }

    fn go(root: &Entity<Root>, cx: &mut VisualTestContext, guild: Option<Id>, channel: Id) {
        root.update(cx, |root, cx| {
            match guild {
                Some(guild) => root.select(guild, Some(channel)),
                None => root.select_home(Some(channel)),
            }
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn press(cx: &mut VisualTestContext, at: Point<Pixels>, button: MouseButton) {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_down(at, button, Modifiers::none());
        cx.simulate_mouse_up(at, button, Modifiers::none());
        cx.run_until_parked();
    }

    fn rows(root: &Entity<Root>, cx: &mut VisualTestContext) -> Vec<(String, bool)> {
        root.read_with(cx, |root, _| {
            let open = root.context.open.as_ref().expect("an open menu");
            open.items
                .iter()
                .filter_map(|entry| match entry {
                    Entry::Row(row) => Some((row.label.clone(), !row.disabled)),
                    _ => None,
                })
                .collect()
        })
    }

    /// The middle of the channel's tab with the pointer off the bar: a compact tab under it is wider and moves the
    /// tabs after it.
    fn tab_centre(cx: &mut VisualTestContext, channel: Id) -> Point<Pixels> {
        cx.simulate_mouse_move(point(px(600.), px(400.)), None, Modifiers::none());
        cx.run_until_parked();
        tab_bounds(cx, channel).center()
    }

    /// A right click on the channel's tab, then a click on the row.
    fn choose(root: &Entity<Root>, cx: &mut VisualTestContext, channel: Id, label: &str) {
        let at = tab_centre(cx, channel);
        press(cx, at, MouseButton::Right);
        let row = root.read_with(cx, |root, _| {
            let index = root.context_row_index(label).expect("the row");
            root.tip_anchors.borrow()[format!("context-row-{index}").as_str()].center()
        });
        press(cx, row, MouseButton::Left);
        // A box to tick leaves the menu open.
        root.update(cx, |root, cx| root.close_context_menu(cx));
        cx.run_until_parked();
    }

    #[test]
    fn a_pinned_tab_can_be_only_as_wide_as_its_picture() {
        run(&[("pinnedTabsAsIcons", true)], |root, cx| {
            let plain = tab_bounds(cx, GENERAL);
            assert_eq!(plain.size.width, px(150.));
            assert!(drawn(cx, "channel-tabs-divider".into()).is_none());

            choose(root, cx, GENERAL, "Pin Tab");
            let icon = tab_bounds(cx, GENERAL);
            assert_eq!((icon.size.width, icon.size.height), (px(24.), px(24.)));
            assert!(
                drawn(cx, "channel-tabs-divider".into()).is_none(),
                "nothing stands after it"
            );

            // The others follow a divider and keep their width; a conversation can be pinned as well.
            go(root, cx, Some(GUILD), SECOND);
            go(root, cx, None, DM);
            root.update(cx, |_, cx| {
                open_channel_in_new_tab(ME, Some(OTHER), ELSEWHERE, false);
                cx.notify();
            });
            cx.run_until_parked();
            choose(root, cx, DM, "Pin Tab");
            assert_eq!(tabs(), [(GENERAL, true), (DM, true), (ELSEWHERE, false)]);
            let (first, second) = (tab_bounds(cx, GENERAL), tab_bounds(cx, DM));
            assert_eq!(second.size.width, px(24.));
            assert_eq!(second.left() - first.right(), px(4.), "only the bar's gap");
            let divider = drawn(cx, "channel-tabs-divider".into()).expect("the divider");
            assert_eq!(divider.size.width, px(1.));
            let last = tab_bounds(cx, ELSEWHERE);
            assert!(second.right() < divider.left() && divider.right() < last.left());
            assert_eq!(last.size.width, px(150.));

            // Off again, a pinned tab has its name back.
            crate::plugins::update(|plugins| {
                plugins.set_value(ID, "pinnedTabsAsIcons", &Value::Bool(false));
            });
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert_eq!(tab_bounds(cx, GENERAL).size.width, px(150.));
            assert!(drawn(cx, "channel-tabs-divider".into()).is_none());
        });
    }

    #[test]
    fn unread_messages_show_on_the_picture_of_a_pinned_tab() {
        run(&[("pinnedTabsAsIcons", true)], |root, cx| {
            root.update(cx, |_, cx| {
                open_channel_in_new_tab(ME, Some(OTHER), ELSEWHERE, false);
                cx.notify();
            });
            cx.run_until_parked();
            choose(root, cx, ELSEWHERE, "Pin Tab");
            go(root, cx, Some(GUILD), SECOND);
            let id = tab_of(ELSEWHERE);
            let dot = format!("channel-tab-unread-{id}");
            let count = format!("channel-tab-count-{id}");
            assert!(drawn(cx, dot.clone()).is_none());

            let message = |id: Id, mentions: Value| {
                json!({
                    "id": id.to_string(), "channel_id": ELSEWHERE.to_string(),
                    "guild_id": OTHER.to_string(), "type": 0, "content": "hi",
                    "timestamp": "2026-01-01T00:00:00Z",
                    "author": {"id": FRIEND.to_string(), "username": "friend"},
                    "member": {"roles": []}, "mentions": mentions,
                })
            };
            let arrive = |cx: &mut VisualTestContext, message: Value| {
                root.update(cx, |root, cx| {
                    let acted = crate::plugins::acted();
                    assert!(
                        root.message_elsewhere("MESSAGE_CREATE", &message, acted)
                            .is_none(),
                        "the bar is drawn again"
                    );
                    root.stores.dispatch("MESSAGE_CREATE", &message);
                    cx.notify();
                });
                cx.run_until_parked();
            };
            arrive(cx, message(1 << 60, json!([])));
            let tab = tab_bounds(cx, ELSEWHERE);
            let mark = drawn(cx, dot.clone()).expect("the dot");
            assert!(tab.contains(&mark.center()));
            assert_eq!(tab.size.width, px(24.), "the dot takes no room");

            let me = json!([{"id": ME.to_string(), "username": "me"}]);
            arrive(cx, message((1 << 60) + 1, me));
            let mark = drawn(cx, count).expect("the count");
            assert!(tab.contains(&mark.center()));
            assert!(drawn(cx, dot).is_none(), "the count stands for the dot");
            assert_eq!(tab_bounds(cx, ELSEWHERE).size.width, px(24.));
        });
    }

    #[test]
    fn a_bookmark_shows_its_picture_and_what_is_unread() {
        run(&[("showBookmarkBar", true)], |root, cx| {
            STATE.with(|c| {
                let mut st = c.borrow_mut();
                toggle_bookmark_channel(&mut st.bookmarks, ELSEWHERE, Some(OTHER), "elsewhere".to_owned());
                toggle_bookmark_channel(&mut st.bookmarks, DM, None, "A Friend".to_owned());
            });
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            for channel in [ELSEWHERE, DM] {
                let picture = drawn(cx, format!("ct-bm-picture-{channel}")).expect("the picture");
                assert_eq!((picture.size.width, picture.size.height), (px(16.), px(16.)));
            }
            let dot = format!("ct-bm-unread-{ELSEWHERE}");
            let count = format!("ct-bm-count-{ELSEWHERE}");
            assert!(drawn(cx, dot.clone()).is_none() && drawn(cx, count.clone()).is_none());

            let arrive = |cx: &mut VisualTestContext, id: Id, mentions: Value| {
                let message = json!({
                    "id": id.to_string(), "channel_id": ELSEWHERE.to_string(),
                    "guild_id": OTHER.to_string(), "type": 0, "content": "hi",
                    "timestamp": "2026-01-01T00:00:00Z",
                    "author": {"id": FRIEND.to_string(), "username": "friend"},
                    "member": {"roles": []}, "mentions": mentions,
                });
                root.update(cx, |root, cx| {
                    root.stores.dispatch("MESSAGE_CREATE", &message);
                    cx.notify();
                });
                cx.run_until_parked();
            };
            arrive(cx, 1 << 60, json!([]));
            assert!(drawn(cx, dot.clone()).is_some() && drawn(cx, count.clone()).is_none());
            arrive(cx, (1 << 60) + 1, json!([{"id": ME.to_string(), "username": "me"}]));
            assert!(drawn(cx, dot).is_none(), "the count stands for the dot");
            assert!(drawn(cx, count).is_some());
        });
    }

    #[test]
    fn the_tooltip_of_an_icon_tab_names_nothing_in_streamer_mode() {
        run(&[("pinnedTabsAsIcons", true)], |root, cx| {
            choose(root, cx, GENERAL, "Pin Tab");
            let at = tab_centre(cx, GENERAL);
            let away = point(px(600.), px(400.));
            let hover = |cx: &mut VisualTestContext| {
                root.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                cx.simulate_mouse_move(away, None, Modifiers::none());
                cx.simulate_mouse_move(at, None, Modifiers::none());
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    root.tip.as_ref().and_then(|tip| tip.text()).map(str::to_owned)
                })
            };
            assert_eq!(hover(cx).as_deref(), Some("general (First Server)"));
            let streamer = "streaming_enable_streamer_mode";
            crate::notifications::set_switch(streamer, true, Some(ME));
            assert_eq!(hover(cx), None);
            // Streamer Mode that leaves personal information alone leaves the tooltip too.
            let personal = "streamer_mode_hide_personal_information";
            crate::notifications::set_switch(personal, false, Some(ME));
            assert!(hover(cx).is_some());
        });
    }

    #[test]
    fn the_plus_button_opens_what_is_picked_in_a_new_tab() {
        run(&[], |root, cx| {
            let pick = |cx: &mut VisualTestContext, name: &str| {
                let plus = drawn(cx, "channel-tabs-new".to_owned()).expect("the plus button");
                press(cx, plus.center(), MouseButton::Left);
                root.read_with(cx, |root, _| assert!(root.quick_switcher.is_some()));
                cx.simulate_input(name);
                cx.run_until_parked();
                cx.simulate_keystrokes("enter");
                cx.run_until_parked();
                root.read_with(cx, |root, _| assert!(root.quick_switcher.is_none()));
            };
            pick(cx, "#second");
            assert_eq!(tabs(), [(GENERAL, false), (SECOND, false)]);
            assert_eq!(selected(), Some(SECOND));
            // From the Friends page too.
            root.update(cx, |root, cx| {
                root.select_home(None);
                cx.notify();
            });
            cx.run_until_parked();
            pick(cx, "#elsewhere");
            assert_eq!(tabs(), [(GENERAL, false), (SECOND, false), (ELSEWHERE, false)]);
            assert_eq!(selected(), Some(ELSEWHERE));
            // The channel that already shows: nothing is left over for the next one.
            pick(cx, "#elsewhere");
            go(root, cx, None, DM);
            assert_eq!(tabs(), [(GENERAL, false), (SECOND, false), (DM, false)]);
        });
    }

    #[test]
    fn a_tab_opens_where_it_was_left() {
        run(&[("openInNewTabAutoSwitch", false)], |root, cx| {
            let page: Vec<_> = (0..50)
                .map(|i| {
                    json!({"id": (900_100 - i).to_string(), "channel_id": GENERAL.to_string(),
                        "author": {"id": FRIEND.to_string(), "username": "friend"}, "type": 0,
                        "timestamp": "2026-11-01T12:00:00Z", "content": "A row of history"})
                })
                .collect();
            root.update(cx, |root, cx| {
                root.stores.load_messages(GENERAL, &json!(page));
                root.rebuild_rows();
                cx.notify();
            });
            cx.run_until_parked();
            open_channel_in_new_tab(ME, Some(GUILD), SECOND, false);
            assert_eq!(selected(), Some(GENERAL));
            // Counted from the end: the loading placeholders above the page are a random number of rows.
            root.update(cx, |root, cx| {
                root.list.scroll_to(gpui::ListOffset {
                    item_ix: root.list.item_count() - 48,
                    offset_in_item: px(5.),
                });
                cx.notify();
            });
            cx.run_until_parked();
            for channel in [SECOND, GENERAL] {
                let tab = tab_of(channel);
                root.update(cx, |root, cx| root.channel_tabs_switch_to(tab, cx));
                cx.run_until_parked();
                assert_eq!(root.read_with(cx, |root, _| root.channel), Some(channel));
            }
            root.read_with(cx, |root, _| {
                let top = root.list.logical_scroll_top();
                assert_eq!(
                    (root.list.item_count() - top.item_ix, top.offset_in_item),
                    (48, px(5.))
                );
            });
        });
    }

    #[test]
    fn a_right_click_opens_the_menu_and_its_rows_act() {
        run(&[("openInNewTabAutoSwitch", false)], |root, cx| {
            let at = tab_centre(cx, GENERAL);
            press(cx, at, MouseButton::Right);
            assert_eq!(tabs(), [(GENERAL, false)], "the click alone pins nothing");
            assert_eq!(
                rows(root, cx),
                [
                    ("Mark As Read", false),
                    ("Pin Tab", true),
                    ("Compact", true),
                    ("Bookmark Bar", true),
                ]
                .map(|(label, on)| (label.to_owned(), on))
            );
            root.update(cx, |root, cx| {
                root.close_context_menu(cx);
                for (guild, channel) in [
                    (Some(GUILD), SECOND),
                    (Some(OTHER), ELSEWHERE),
                    (None, DM),
                    (None, GROUP),
                ] {
                    open_channel_in_new_tab(ME, guild, channel, false);
                }
                cx.notify();
            });
            cx.run_until_parked();

            choose(root, cx, SECOND, "Compact");
            assert_eq!(tab_bounds(cx, SECOND).size.width, px(36.));
            choose(root, cx, SECOND, "Pin Tab");
            assert_eq!(tabs()[0], (SECOND, true));
            choose(root, cx, SECOND, "Unpin Tab");
            assert_eq!(tabs()[0], (SECOND, false));
            choose(root, cx, SECOND, "Pin Tab");

            let at = tab_centre(cx, SECOND);
            press(cx, at, MouseButton::Right);
            assert_eq!(
                rows(root, cx),
                [
                    ("Mark As Read", false),
                    ("Unpin Tab", true),
                    ("Compact", true),
                    ("Close Tab", true),
                    ("Close Other Tabs", true),
                    ("Close Tabs to the Right", true),
                    ("Close Tabs to the Left", false),
                    ("Reopen Closed Tab", false),
                    ("Bookmark Bar", true),
                ]
                .map(|(label, on)| (label.to_owned(), on))
            );
            root.update(cx, |root, cx| root.close_context_menu(cx));
            cx.run_until_parked();

            choose(root, cx, DM, "Close Tabs to the Right");
            choose(root, cx, DM, "Close Tabs to the Left");
            assert_eq!(tabs(), [(SECOND, true), (DM, false)]);
            root.read_with(cx, |root, _| {
                assert_eq!((root.guild, root.channel), (None, Some(DM)), "its channel shows");
            });
            choose(root, cx, DM, "Reopen Closed Tab");
            root.read_with(cx, |root, _| {
                assert_eq!((root.guild, root.channel), (Some(GUILD), Some(GENERAL)));
            });
            assert_eq!(selected(), Some(GENERAL));
            choose(root, cx, GENERAL, "Close Tab");
            assert_eq!(tabs(), [(SECOND, true), (DM, false)]);
            choose(root, cx, SECOND, "Bookmark Bar");
            assert!(!config().expect("the plugin is on").show_bookmark_bar);
        });
    }

    #[test]
    fn a_pinned_tab_stays_when_the_window_goes_elsewhere() {
        run(&[], |root, cx| {
            choose(root, cx, GENERAL, "Pin Tab");
            // A conversation opens beside it, and the pinned channel leads back to its own tab.
            go(root, cx, None, DM);
            assert_eq!(tabs(), [(GENERAL, true), (DM, false)]);
            assert_eq!(selected(), Some(DM));
            root.update(cx, |root, cx| root.go_back(cx));
            cx.run_until_parked();
            assert_eq!(tabs(), [(GENERAL, true), (DM, false)]);
            assert_eq!(selected(), Some(GENERAL));
            root.update(cx, |root, cx| root.go_forward(cx));
            cx.run_until_parked();
            assert_eq!(tabs(), [(GENERAL, true), (DM, false)]);
            assert_eq!(selected(), Some(DM));

            // A pinned conversation, then a forum's post.
            choose(root, cx, DM, "Pin Tab");
            go(root, cx, Some(GUILD), POST);
            assert_eq!(tabs(), [(GENERAL, true), (DM, true), (POST, false)]);
            assert_eq!(selected(), Some(POST));
            // A pinned post, then a channel of its server.
            choose(root, cx, POST, "Pin Tab");
            go(root, cx, Some(GUILD), SECOND);
            assert_eq!(
                tabs(),
                [(GENERAL, true), (DM, true), (POST, true), (SECOND, false)]
            );
            // From a tab that is not pinned the next channel takes its place, as before.
            go(root, cx, Some(OTHER), ELSEWHERE);
            assert_eq!(tabs()[3], (ELSEWHERE, false));

            // A click on the pinned tab opens its channel.
            let at = tab_centre(cx, DM);
            press(cx, at, MouseButton::Left);
            root.read_with(cx, |root, _| {
                assert_eq!((root.guild, root.channel), (None, Some(DM)));
            });
            assert_eq!(tabs().len(), 4);
        });
    }

    #[test]
    fn a_tab_is_dragged_to_another_place() {
        run(&[], |root, cx| {
            root.update(cx, |_, cx| {
                open_channel_in_new_tab(ME, Some(GUILD), SECOND, false);
                open_channel_in_new_tab(ME, None, DM, false);
                cx.notify();
            });
            cx.run_until_parked();
            let order = || tabs().into_iter().map(|(channel, _)| channel).collect::<Vec<_>>();
            assert_eq!(order(), [GENERAL, SECOND, DM]);
            let drag = |cx: &mut VisualTestContext, from: Id, to: Id| {
                let (from, to) = (tab_bounds(cx, from).center(), tab_bounds(cx, to).center());
                let left = MouseButton::Left;
                cx.simulate_mouse_move(from, None, Modifiers::none());
                cx.simulate_mouse_down(from, left, Modifiers::none());
                cx.simulate_mouse_move(from + point(px(8.), px(0.)), left, Modifiers::none());
                cx.simulate_mouse_move(to, left, Modifiers::none());
                cx.simulate_mouse_up(to, left, Modifiers::none());
                cx.run_until_parked();
            };
            drag(cx, GENERAL, DM);
            assert_eq!(order(), [SECOND, DM, GENERAL]);
            root.read_with(cx, |root, _| assert_eq!(root.channel, Some(GENERAL)));
            choose(root, cx, GENERAL, "Pin Tab");
            drag(cx, DM, GENERAL);
            assert_eq!(order(), [GENERAL, DM, SECOND], "a pinned tab stays first");
        });
    }
}
