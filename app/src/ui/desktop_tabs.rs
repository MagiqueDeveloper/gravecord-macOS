//! Desktop navigation tabs. Only the active route uses Root's chat, editors and
//! voice connection. Inactive tabs hold a route and their own navigation stack.
//! https://support.discord.com/hc/en-us/articles/45626011055895
use super::history::{History, Route};
use super::{Root, color, icon};
use dc_state::Id;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, MouseButton, SharedString, div, img, prelude::*,
    px,
};
use serde::{Deserialize, Serialize};

const MAX_TABS: usize = 9;
const ENABLED_KEY: &str = "desktopTabsEnabled";

pub(super) fn preference() -> bool {
    cfg!(test)
        || crate::storage::get(ENABLED_KEY)
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
}

#[derive(Default)]
pub(crate) struct ChannelTabsState {
    account: Option<Id>,
    pub(super) tabs: Vec<Tab>,
    active: u64,
    last_id: u64,
    dirty: bool,
    clock_pending: bool,
}

pub(super) struct Tab {
    pub(super) id: u64,
    pub(super) route: Route,
    pub(super) pinned: bool,
    // The selected tab lends its history to Root. A pinned tab also keeps
    // a snapshot, in case a navigation forks it before the next render.
    history: History,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacCloseDecision {
    ClosedTab,
    Blocked,
    CloseWindow,
}

#[cfg(any(target_os = "macos", test))]
fn mac_close_tab_decision(modal_or_layer_open: bool, multiple_tabs: bool) -> MacCloseDecision {
    if modal_or_layer_open {
        MacCloseDecision::Blocked
    } else if multiple_tabs {
        MacCloseDecision::ClosedTab
    } else {
        MacCloseDecision::CloseWindow
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Close {
    One,
    Others,
    Right,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    active: usize,
    tabs: Vec<(Route, bool)>,
}

impl ChannelTabsState {
    fn restore(
        account: Id,
        here: Route,
        saved: Option<Saved>,
        valid: impl Fn(Route) -> bool,
    ) -> Self {
        let mut state = Self {
            account: Some(account),
            ..Self::default()
        };
        if let Some(saved) = saved {
            for (i, (route, pinned)) in saved.tabs.into_iter().take(MAX_TABS).enumerate() {
                if !valid(route) {
                    continue;
                }
                let id = state.push(route, pinned, History::default());
                if i == saved.active {
                    state.active = id;
                }
            }
        }
        // Startup routing may have followed a link, or a saved channel
        // might have disappeared. Never visit a background tab to restore it.
        if !state
            .tabs
            .iter()
            .any(|tab| tab.id == state.active && tab.route == here)
        {
            state.active = if let Some(index) = state.tabs.iter().position(|tab| tab.route == here)
            {
                state.tabs[index].id
            } else if state.tabs.len() < MAX_TABS {
                state.push(here, false, History::default())
            } else {
                // At the limit a deep link replaces the selected tab only.
                let index = state.index(state.active).unwrap_or_default();
                let tab = &mut state.tabs[index];
                tab.route = here;
                tab.pinned = false;
                tab.id
            };
        }
        state.dirty = false;
        state
    }

    /// While hidden the window owns a single navigation history. Keep a copy
    /// for the selected tab, just as we already do for pinned tabs.
    fn pause(&mut self, live: &History) {
        if let Some(index) = self.index(self.active) {
            self.tabs[index].history = live.clone();
        }
    }

    /// Never overwrite a tab just because the user visited a different
    /// channel with the bar hidden. At capacity restore the selected tab.
    fn resume(&mut self, here: Route, live: &mut History) -> Option<Route> {
        let index = self.index(self.active)?;
        if self.tabs[index].route == here {
            self.tabs[index].history = if self.tabs[index].pinned {
                live.clone()
            } else {
                History::default()
            };
            return None;
        }
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.route == here) {
            self.active = tab.id;
            tab.history = if tab.pinned {
                live.clone()
            } else {
                History::default()
            };
            self.dirty = true;
        } else if !self.full() {
            self.active = self.push(here, false, History::default());
        } else {
            let tab = &mut self.tabs[index];
            *live = if tab.pinned {
                tab.history.clone()
            } else {
                std::mem::take(&mut tab.history)
            };
            return Some(tab.route);
        }
        None
    }

    fn snapshot(&self) -> Saved {
        Saved {
            active: self.index(self.active).unwrap_or_default(),
            tabs: self.tabs.iter().map(|t| (t.route, t.pinned)).collect(),
        }
    }

    pub(super) fn full(&self) -> bool {
        self.tabs.len() >= MAX_TABS
    }

    fn index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    fn push(&mut self, route: Route, pinned: bool, history: History) -> u64 {
        debug_assert!(self.tabs.len() < MAX_TABS);
        self.last_id += 1;
        self.tabs.push(Tab {
            id: self.last_id,
            route,
            pinned,
            history,
        });
        self.dirty = true;
        self.last_id
    }

    /// Observe regular navigation, including back, forward and route changes
    /// that don't originate from a sidebar click (search, a link, a shortcut).
    /// A place that already has a tab is shown in that tab, and the one it was
    /// opened from stays where it was. Back and forward stay in their own tab.
    fn follow(&mut self, here: Route, live: &mut History) {
        let Some(i) = self.index(self.active) else {
            return;
        };
        if self.tabs[i].route == here {
            return;
        }
        let known = self.tabs.iter().find(|tab| tab.route == here);
        if let Some(id) = known.map(|tab| tab.id)
            && live.unvisit(self.tabs[i].route)
        {
            self.select(id, live);
            return;
        }
        if self.tabs[i].pinned && self.tabs.len() < MAX_TABS {
            self.active = self.push(here, false, History::default());
        } else {
            let tab = &mut self.tabs[i];
            tab.pinned = false;
            tab.route = here;
            tab.history = History::default();
            self.dirty = true;
        }
    }

    // Losing access to the active channel is a forced redirect, not a
    // navigation out of a pin. Let the ordinary router choose its fallback.
    fn discard_missing(&mut self, mut valid: impl FnMut(Route) -> bool) {
        let active = self.active;
        self.tabs.retain_mut(|tab| {
            if valid(tab.route) {
                return true;
            }
            if tab.id == active {
                self.dirty |= tab.pinned;
                tab.pinned = false;
                return true;
            }
            self.dirty = true;
            false
        });
    }

    fn pin(&mut self, id: u64, live: &History) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        tab.pinned = !tab.pinned;
        if self.active == id {
            tab.history = if tab.pinned {
                live.clone()
            } else {
                History::default()
            };
        }
        self.dirty = true;
    }

    fn open(&mut self, route: Route, live: &History) -> Option<u64> {
        if self.tabs.len() >= MAX_TABS {
            return None;
        }
        let from = self.tabs.get(self.index(self.active)?)?.route;
        let mut history = live.clone();
        history.visit(from, route);
        Some(self.push(route, false, history))
    }

    fn select(&mut self, id: u64, live: &mut History) -> Option<Route> {
        if id == self.active {
            return None;
        }
        let target = self.index(id)?;
        let previous = self.index(self.active);
        let next = &mut self.tabs[target];
        let route = next.route;
        let history = if next.pinned {
            next.history.clone()
        } else {
            std::mem::take(&mut next.history)
        };
        let old = std::mem::replace(live, history);
        if let Some(i) = previous {
            self.tabs[i].history = old;
        }
        self.active = id;
        self.dirty = true;
        Some(route)
    }

    fn close(&mut self, id: u64, mode: Close, live: &mut History) -> Option<Route> {
        let index = self.index(id)?;
        if self.tabs.len() == 1 {
            return None;
        }
        let old_len = self.tabs.len();
        let mut right = false;
        self.tabs.retain(|tab| {
            if tab.id == id {
                right = true;
                return mode != Close::One;
            }
            tab.pinned || mode == Close::One || (mode == Close::Right && !right)
        });
        if self.tabs.len() == old_len {
            return None;
        }
        self.dirty = true;
        if self.index(self.active).is_some() {
            return None;
        }
        let next = if mode == Close::One {
            self.tabs[index.min(self.tabs.len() - 1)].id
        } else {
            id
        };
        self.select(next, live)
    }

    fn reorder(&mut self, id: u64, target: u64) {
        if id == target {
            return;
        }
        if let (Some(from), Some(to)) = (self.index(id), self.index(target)) {
            let tab = self.tabs.remove(from);
            self.tabs.insert(to, tab);
            self.dirty = true;
        }
    }

    fn step(&self, back: bool) -> Option<u64> {
        let count = self.tabs.len();
        if count < 2 {
            return None;
        }
        let index = self.index(self.active)?;
        Some(self.tabs[(index + if back { count - 1 } else { 1 }) % count].id)
    }
}

fn storage_key(account: Id) -> String {
    format!("desktopTabs:{account}")
}

fn shifted_digit_index_for(is_macos: bool, shift: bool, key: &str) -> Option<usize> {
    if shift {
        return key
            .parse::<usize>()
            .ok()
            .filter(|i| (1..=9).contains(i))
            .map(|i| i - 1);
    }
    if is_macos {
        return match key {
            "!" => Some(0),
            "@" => Some(1),
            "#" => Some(2),
            "$" => Some(3),
            "%" => Some(4),
            "^" => Some(5),
            "&" => Some(6),
            "*" => Some(7),
            "(" => Some(8),
            _ => None,
        };
    }
    None
}

pub(super) fn shifted_digit_index(key: &gpui::Keystroke) -> Option<usize> {
    shifted_digit_index_for(cfg!(target_os = "macos"), key.modifiers.shift, &key.key)
}

impl Root {
    #[cfg(feature = "capture")]
    pub(crate) fn desktop_tab_report(&self) -> String {
        let tabs = &self.channel_tabs;
        let state = serde_json::json!({
            "enabled": self.desktop_tabs_enabled,
            "active": tabs.index(tabs.active),
            "here": self.route().path(),
            "tabs": tabs.tabs.iter().map(|t| (t.route.path(), t.pinned)).collect::<Vec<_>>(),
        });
        state.to_string()
    }

    pub(super) fn set_desktop_tabs_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.desktop_tabs_enabled == enabled {
            return;
        }
        if !enabled {
            self.sync_desktop_tabs();
            self.channel_tabs.pause(&self.history);
        }
        self.desktop_tabs_enabled = enabled;
        if !cfg!(test) && !crate::storage::settings_writes_blocked() {
            crate::storage::set(ENABLED_KEY, serde_json::Value::Bool(enabled));
        }
        if enabled && self.native_tabs_enabled() {
            if self.channel_tabs.account == self.stores.current_user.as_ref().map(|u| u.id) {
                self.recheck_desktop_tabs(cx);
                let here = self.route();
                if let Some(route) = self.channel_tabs.resume(here, &mut self.history) {
                    self.finish_desktop_tab(Some(route), cx);
                }
            }
            self.sync_desktop_tabs();
        }
        // The title bar can be cached separately from the chat. ChannelTabs
        // can also occupy either edge of the window, including in a call.
        super::regions::invalidate_all(cx);
        cx.notify();
    }

    /// ChannelTabs was turned on while "Desktop tabs" was off, which hides the plugin's bar too.
    pub(super) fn show_tabs_for_plugin(&mut self) {
        if self.desktop_tabs_enabled {
            return;
        }
        self.desktop_tabs_enabled = true;
        if !cfg!(test) && !crate::storage::settings_writes_blocked() {
            crate::storage::set(ENABLED_KEY, serde_json::Value::Bool(true));
        }
    }

    pub(super) fn native_tabs_enabled(&self) -> bool {
        self.desktop_tabs_enabled && self.ready
            // A start-cache snapshot can be missing a DM or a server. Do
            // not filter saved tabs against it before the complete READY.
            && !self.hydrated_from_cache
            && self.stores.current_user.is_some()
            && (crate::plugins::bypassed() || !crate::plugins::with(|p| p.is_on("ChannelTabs")))
    }

    fn tab_route_available(&self, route: Route) -> bool {
        match (route.guild, route.channel) {
            (Some(id), channel) => self
                .stores
                .guild(id)
                .is_some_and(|g| channel.is_none_or(|id| self.can_select_guild_channel(g, id))),
            (None, Some(id)) => self.stores.private_channels.iter().any(|dm| dm.id == id),
            (None, None) => true,
        }
    }

    pub(super) fn recheck_desktop_tabs(&mut self, cx: &mut Context<Self>) {
        if self.channel_tabs.tabs.is_empty() {
            return;
        }
        let mut state = std::mem::take(&mut self.channel_tabs);
        state.discard_missing(|route| self.tab_route_available(route));
        self.channel_tabs = state;
        if self.channel_tabs.dirty {
            super::regions::wake_kinds(cx, &[super::regions::Kind::Titlebar]);
            cx.notify();
        }
    }

    fn save_desktop_tabs(&mut self) {
        if !std::mem::take(&mut self.channel_tabs.dirty)
            || cfg!(test)
            || crate::storage::settings_writes_blocked()
        {
            return;
        }
        if let Some(account) = self.channel_tabs.account {
            let key = storage_key(account);
            if self.channel_tabs.tabs.len() == 1 && !self.channel_tabs.tabs[0].pinned {
                if crate::storage::get(&key).is_some() {
                    crate::storage::remove(&key);
                }
            } else if let Ok(data) = serde_json::to_value(self.channel_tabs.snapshot()) {
                crate::storage::set(&key, data);
            }
        }
    }

    // This runs before the cached title bar is placed, and before a tab
    // action so rapid key sequences work even between two paints.
    pub(super) fn sync_desktop_tabs(&mut self) {
        if !self.desktop_tabs_enabled {
            if self.channel_tabs.account != self.stores.current_user.as_ref().map(|user| user.id) {
                self.channel_tabs = ChannelTabsState::default();
            }
            return;
        }
        if !self.native_tabs_enabled() {
            if self.channel_tabs.account.is_some() {
                self.channel_tabs = ChannelTabsState::default();
            }
            return;
        }
        let Some(account) = self.stores.current_user.as_ref().map(|u| u.id) else {
            return;
        };
        let here = self.route();
        if self.channel_tabs.account != Some(account) {
            let saved = if cfg!(test) || crate::storage::settings_writes_blocked() {
                None
            } else {
                crate::storage::get(&storage_key(account))
                    .and_then(|v| serde_json::from_value(v).ok())
            };
            self.channel_tabs =
                ChannelTabsState::restore(account, here, saved, |r| self.tab_route_available(r));
        }
        self.channel_tabs.follow(here, &mut self.history);
        self.save_desktop_tabs();
    }

    fn finish_desktop_tab(&mut self, route: Option<Route>, cx: &mut Context<Self>) {
        if let Some(route) = route {
            self.close_all_context_menus();
            let destination = if self.tab_route_available(route) {
                route
            } else {
                Route::default()
            };
            self.apply_route(destination, cx);
            let actual = self.route();
            if let Some(i) = self.channel_tabs.index(self.channel_tabs.active) {
                self.channel_tabs.tabs[i].route = actual;
                if destination != route {
                    self.channel_tabs.tabs[i].pinned = false;
                }
            }
        }
        self.save_desktop_tabs();
        super::regions::wake_kinds(cx, &[super::regions::Kind::Titlebar]);
        cx.notify();
    }

    pub(super) fn new_desktop_tab(
        &mut self,
        route: Route,
        background: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.native_tabs_enabled() {
            return;
        }
        self.sync_desktop_tabs();
        if !self.tab_route_available(route) {
            return;
        }
        if let Some(id) = self.channel_tabs.open(route, &self.history) {
            let selected = if background {
                None
            } else {
                self.channel_tabs.select(id, &mut self.history)
            };
            self.finish_desktop_tab(selected, cx);
        }
    }

    /// The row takes focus on mouse down, before its click handler knows
    /// whether navigation stays in the background. Keep the previous field
    /// and its caret in place for a modified click, including at the limit.
    pub(super) fn keep_input_for_background_tab(
        &mut self,
        event: &gpui::MouseDownEvent,
        window: &mut gpui::Window,
        _: &mut Context<Self>,
    ) {
        if (event.modifiers.control || event.modifiers.platform) && self.native_tabs_enabled() {
            window.prevent_default();
        }
    }

    /// Makes the middle button on `row` open its channel in a tab behind the open one (`onAuxClick` of the channel, DM,
    /// thread and server rows, module 753502, as Ctrl+Click does). A press held or dragged there autoscrolls the list
    /// instead (`autoscroll::arm`).
    pub(super) fn middle_click_tab<E: gpui::StatefulInteractiveElement>(
        row: E,
        guild: Option<Id>,
        channel: Option<Id>,
        cx: &Context<Self>,
    ) -> E {
        row.on_mouse_down(
            MouseButton::Left,
            cx.listener(Self::keep_input_for_background_tab),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                if this.native_tabs_enabled() {
                    window.prevent_default();
                    cx.stop_propagation();
                    super::autoscroll::arm(&this.autoscroll, event.position, window, cx);
                }
            }),
        )
        .on_aux_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
            if event.is_middle_click() && !super::autoscroll::press_taken() {
                this.background_tab(guild, channel, cx);
            }
        }))
    }

    pub(super) fn background_tab(
        &mut self,
        guild: Option<Id>,
        channel: Option<Id>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.native_tabs_enabled() {
            return false;
        }
        let channel = channel.or_else(|| guild.and_then(|id| self.last_channel_of(id)));
        self.new_desktop_tab(
            Route {
                guild,
                channel,
                ..Route::default()
            },
            true,
            cx,
        );
        true
    }

    fn switch_desktop_tab(&mut self, id: u64, cx: &mut Context<Self>) {
        if !self.native_tabs_enabled() {
            return;
        }
        self.sync_desktop_tabs();
        if let Some(route) = self.channel_tabs.select(id, &mut self.history) {
            self.returning_to_a_tab(|this| this.finish_desktop_tab(Some(route), cx));
        }
    }

    pub(super) fn pin_desktop_tab(&mut self, id: Option<u64>, cx: &mut Context<Self>) {
        if !self.native_tabs_enabled() {
            return;
        }
        self.sync_desktop_tabs();
        self.channel_tabs
            .pin(id.unwrap_or(self.channel_tabs.active), &self.history);
        self.finish_desktop_tab(None, cx);
    }

    pub(super) fn close_desktop_tab(
        &mut self,
        id: Option<u64>,
        how: Close,
        cx: &mut Context<Self>,
    ) {
        if !self.native_tabs_enabled() {
            return;
        }
        self.sync_desktop_tabs();
        let target = id.unwrap_or(self.channel_tabs.active);
        let selected = self.channel_tabs.close(target, how, &mut self.history);
        self.returning_to_a_tab(|this| this.finish_desktop_tab(selected, cx));
    }

    /// Handles macOS `Cmd+W` on the main window. Returns `true` when the keystroke is consumed
    /// (a tab was closed, or a modal/settings layer blocks closing the window), and `false` only
    /// when it should fall through to closing the native window.
    #[cfg(target_os = "macos")]
    pub(crate) fn close_active_tab_for_mac(&mut self, cx: &mut Context<Self>) -> bool {
        if self.layers_open() || self.modal_open() > 0 {
            return mac_close_tab_decision(true, false) != MacCloseDecision::CloseWindow;
        }
        if self.native_tabs_enabled() {
            self.sync_desktop_tabs();
            return match mac_close_tab_decision(false, self.channel_tabs.tabs.len() > 1) {
                MacCloseDecision::ClosedTab => {
                    self.close_desktop_tab(None, Close::One, cx);
                    true
                }
                MacCloseDecision::Blocked => true,
                MacCloseDecision::CloseWindow => false,
            };
        }
        self.channel_tabs_close_active_if_multiple(cx)
    }

    pub(super) fn desktop_tab_shortcut(
        &mut self,
        key: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = key.modifiers;
        if !self.native_tabs_enabled() || m.alt {
            return false;
        }
        let target = if key.key == "tab" {
            if !m.control || m.platform {
                return false;
            }
            self.sync_desktop_tabs();
            self.channel_tabs.step(m.shift)
        } else {
            let primary = (m.control && !m.platform)
                || (cfg!(target_os = "macos") && m.platform && !m.control);
            if !primary {
                return false;
            }
            let Some(index) = shifted_digit_index(key) else {
                return false;
            };
            self.sync_desktop_tabs();
            self.channel_tabs.tabs.get(index).map(|tab| tab.id)
        };
        if let Some(id) = target {
            self.switch_desktop_tab(id, cx);
            return true;
        }
        false
    }
}

struct DragTab(u64);
struct DragLabel(SharedString);
impl gpui::Render for DragLabel {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(190.))
            .px(px(10.))
            .h(px(26.))
            .flex()
            .items_center()
            .bg(color("--background-base-low"))
            .rounded(px(6.))
            .shadow_md()
            .child(
                div()
                    .truncate()
                    .text_size(px(13.))
                    .text_color(color("--text-default"))
                    .child(crate::emoji_font::name(self.0.clone())),
            )
    }
}

/// The glyph of a channel's type, a thread's or a post's for one of those.
pub(super) fn channel_glyph(guild: &dc_state::Guild, channel: Id) -> &'static str {
    use dc_state::ChannelKind;
    if guild.threads.iter().any(|thread| thread.id == channel) {
        return "cp_thread";
    }
    let found = guild.channels.iter().find(|known| known.id == channel);
    match found.map(|known| known.kind) {
        Some(ChannelKind::Voice) => "clips_voice_on",
        Some(ChannelKind::Other(5)) => "announcement_channel",
        Some(ChannelKind::Other(13)) => "stage_channel",
        Some(ChannelKind::Other(15)) => "forum_channel",
        Some(ChannelKind::Other(16)) => "media_channel",
        _ => "header_hash",
    }
}

fn duration_text(seconds: u64) -> String {
    if seconds >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60
        )
    } else {
        format!("{}:{:02}", seconds / 60, seconds % 60)
    }
}

impl Root {
    fn tab_label(&self, route: Route, compact: bool) -> (String, AnyElement) {
        let pict = |name: &str| icon(name, 16., "--interactive-icon-default").into_any_element();
        if let Some(id) = route.guild
            && let Some(g) = self.stores.guild(id)
        {
            let server = || {
                if let Some(image) = self.images.get(&format!("guild:{id}")).cloned() {
                    img(image)
                        .flex_none()
                        .size(px(16.))
                        .rounded(px(5.))
                        .into_any_element()
                } else {
                    div()
                        .size(px(16.))
                        .rounded(px(5.))
                        .bg(color("--background-base-lower"))
                        .overflow_hidden()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.))
                        .child(crate::emoji_font::name(g.acronym()))
                        .into_any_element()
                }
            };
            if let Some(channel) = route.channel {
                let found = g.channels.iter().find(|c| c.id == channel);
                let thread = g.threads.iter().find(|t| t.id == channel);
                let name = found
                    .map(|c| c.name.clone())
                    .or_else(|| thread.map(|t| t.name.clone()))
                    .unwrap_or_else(|| g.name.clone());
                let in_voice = self
                    .call
                    .as_ref()
                    .is_some_and(|c| c.channel == channel && c.connected);
                if compact && !in_voice {
                    return (name, server());
                }
                let type_icon = if in_voice && thread.is_none() {
                    "clips_voice_on"
                } else {
                    channel_glyph(g, channel)
                };
                let glyph = icon(
                    type_icon,
                    16.,
                    if in_voice {
                        "--text-feedback-positive"
                    } else {
                        "--interactive-icon-default"
                    },
                );
                return (
                    name,
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(server())
                        .child(glyph)
                        .into_any_element(),
                );
            }
            return (g.name.clone(), server());
        }
        if let Some(id) = route.channel
            && let Some(dm) = self.stores.private_channels.iter().find(|d| d.id == id)
        {
            if dm.kind != 3
                && let Some(user) = self.stores.dm_recipient(dm)
            {
                let name = self.dm_display_name(user);
                let src = super::avatar_source(user).0;
                if let Some(image) = self.images.get(&src).cloned() {
                    return (
                        name,
                        img(image).size(px(16.)).rounded_full().into_any_element(),
                    );
                }
                return (name, pict("home_friends"));
            }
            return (
                dm.name
                    .clone()
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| dc_intl::tr("Group DM").to_owned()),
                pict("members"),
            );
        }
        let label = if route.discover.is_some() {
            dc_intl::tr("Discover")
        } else if route.shop {
            dc_intl::tr("Shop")
        } else if route.nitro {
            "Nitro"
        } else if route.quests {
            dc_intl::tr("Quests")
        } else if route.message_requests {
            dc_intl::tr("Message Requests")
        } else if route.library {
            dc_intl::tr("Library")
        } else {
            dc_intl::t("2C4YGg")
        };
        (dc_intl::tr(label).to_owned(), pict("home_friends"))
    }

    fn tab_notice(&self, channel: Id) -> Option<AnyElement> {
        if let Some(call) = self
            .call
            .as_ref()
            .filter(|call| call.channel == channel && call.connected)
            && let Some(since) = call.connected_at
        {
            return Some(
                div()
                    .flex_none()
                    .text_size(px(12.))
                    .text_color(color("--text-feedback-positive"))
                    .child(duration_text(since.elapsed().as_secs()))
                    .into_any_element(),
            );
        }
        if !self.has_unread_or_mentions(channel) {
            return None;
        }
        let mentions = self.stores.read_states.mentions(channel);
        let count = if mentions > 0 {
            mentions
        } else {
            self.stores
                .read_states
                .tracked_ack(channel)
                .and_then(|acked| {
                    self.stores
                        .messages
                        .get(&channel)
                        .map(|rows| rows.iter().rev().take_while(|m| m.id > acked).count() as u64)
                })
                .unwrap_or_default()
        };
        let bg = if mentions > 0 {
            "--background-feedback-notification"
        } else {
            "--text-muted"
        };
        if count == 0 {
            return Some(
                div()
                    .flex_none()
                    .size(px(7.))
                    .rounded_full()
                    .bg(color(bg))
                    .into_any_element(),
            );
        }
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .min_w(px(16.))
                .h(px(16.))
                .px(px(4.))
                .rounded_full()
                .font_weight(FontWeight(700.))
                .text_size(px(11.))
                .text_color(color(if mentions > 0 {
                    "--white"
                } else {
                    "--background-base-lowest"
                }))
                .bg(color(bg))
                .child(if count > 99 {
                    "99+".to_owned()
                } else {
                    count.to_string()
                })
                .into_any_element(),
        )
    }

    fn tab_menu(&mut self, id: u64, at: gpui::Point<gpui::Pixels>, cx: &mut Context<Self>) {
        self.open_context_menu(super::context_menu::Target::ChannelTab(id), at, cx);
    }
}

fn tab_strip_left_inset(traffic_light_inset: f32, rail_width: f32) -> f32 {
    // Matches `history.rs`: two 26px arrows + 2px gap (54px) centred in `rail_width`, plus a 3px gap.
    traffic_light_inset + (rail_width + 54.) / 2. + 3.
}

fn tab_strip_reserved_width(is_macos: bool, traffic_light_inset: f32) -> f32 {
    if is_macos {
        232. + traffic_light_inset
    } else {
        340.
    }
}

impl Root {
    pub(super) fn desktop_tab_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        use super::tooltip::{Side, Tip};
        let can_add = self.channel_tabs.tabs.len() < MAX_TABS;
        let inset = self.traffic_light_inset();
        // Reserve the two sets of title bar controls before sizing the tabs.
        let compact = self.viewport.0
            - tab_strip_reserved_width(cfg!(target_os = "macos"), inset)
            < 116. * self.channel_tabs.tabs.len() as f32;
        let spacing = if compact { 3. } else { 6. };
        let search = self.with_tip(
            "desktop-tabs-search",
            Tip::shortcut(
                dc_intl::tr("Quick Switcher"),
                if cfg!(target_os = "macos") {
                    "cmd+k"
                } else {
                    "ctrl+k"
                },
                Side::Bottom,
            ),
            div()
                .id("desktop-tabs-search-button")
                .size(px(24.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(color("--background-mod-normal")))
                .on_click(cx.listener(|this, _, window, cx| this.open_quick_switcher(window, cx)))
                .child(icon("search", 16., "--interactive-icon-default")),
            cx,
        );
        let tabs = self
            .channel_tabs
            .tabs
            .iter()
            .map(|tab| {
                let (name, art) = self.tab_label(tab.route, compact);
                let id = tab.id;
                let pinned = tab.pinned;
                let active = self.channel_tabs.active == id;
                let channel = tab.route.channel;
                let notice = if !active {
                    channel.and_then(|ch| self.tab_notice(ch))
                } else {
                    None
                };
                let group = SharedString::from(format!("desktop-tab-{id}"));
                let label = SharedString::from(name);
                let drag_label = label.clone();
                // The row already occludes the title bar's drag region. The
                // button must leave the row hovered, or the group's hover
                // style hides the button as soon as the pointer reaches it.
                let action = div()
                    .id(SharedString::from(format!("desktop-tab-action-{id}")))
                    .size(px(20.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(color("--background-mod-strong")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if pinned {
                            this.tab_menu(id, event.position(), cx);
                        } else {
                            this.close_desktop_tab(Some(id), Close::One, cx);
                        }
                    }))
                    .child(icon(
                        if pinned { "clips_more" } else { "close" },
                        15.,
                        "--interactive-icon-default",
                    ));
                let control = if pinned {
                    action.into_any_element()
                } else {
                    self.with_tip(
                        SharedString::from(format!("desktop-tab-close-{id}")),
                        Tip::shortcut(
                            dc_intl::t("In6PEK"),
                            if cfg!(target_os = "macos") {
                                "cmd+w"
                            } else {
                                "ctrl+w"
                            },
                            Side::Bottom,
                        ),
                        action,
                        cx,
                    )
                    .into_any_element()
                };
                let caption = div()
                    .flex()
                    .items_center()
                    .gap(px(spacing))
                    .overflow_hidden()
                    .size_full()
                    .child(div().flex_none().flex().items_center().child(art))
                    .child(
                        div()
                            .min_w(px(0.))
                            .flex_1()
                            .truncate()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color(if active {
                                "--text-default"
                            } else {
                                "--text-muted"
                            }))
                            .child(crate::emoji_font::name(label.clone())),
                    );
                let content = if compact || label.chars().count() > 18 {
                    self.with_tip(
                        SharedString::from(format!("desktop-tab-label-{id}")),
                        Tip::body(super::tooltip::Body::Text(label), Side::Bottom).after(420),
                        caption,
                        cx,
                    )
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .into_any_element()
                } else {
                    caption.flex_1().min_w(px(0.)).into_any_element()
                };
                div()
                    .id(group.clone())
                    .occlude()
                    .group(group.clone())
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(spacing))
                    .px(px(if compact { 4. } else { 8. }))
                    .min_w(px(0.))
                    .w(px(204.))
                    .h(px(26.))
                    .rounded(px(6.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(active, |row| {
                        row.bg(color("--interactive-background-selected"))
                    })
                    .when(!active, |row| {
                        row.hover(|s| s.bg(color("--background-mod-subtle")))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.switch_desktop_tab(id, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.tab_menu(id, e.position, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.close_desktop_tab(Some(id), Close::One, cx);
                        }),
                    )
                    .on_drag(DragTab(id), move |_, _, _, cx| {
                        cx.new(|_| DragLabel(drag_label.clone()))
                    })
                    .drag_over::<DragTab>(|s, _, _, _| s.bg(color("--background-mod-strong")))
                    .on_drop(cx.listener(move |this, drag: &DragTab, _, cx| {
                        this.channel_tabs.reorder(drag.0, id);
                        this.finish_desktop_tab(None, cx);
                    }))
                    .children(
                        pinned.then(|| icon("pin", 15., "--interactive-icon-default").flex_none()),
                    )
                    .child(content)
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .h(px(20.))
                            .min_w(px(if compact && notice.is_none() { 0. } else { 20. }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .children(notice.map(|n| {
                                div().group_hover(group.clone(), |s| s.invisible()).child(n)
                            }))
                            .children((self.channel_tabs.tabs.len() > 1 || pinned).then(|| {
                                div()
                                    .absolute()
                                    .right(px(0.))
                                    .when(compact, |control| {
                                        control.rounded(px(4.)).bg(color("--background-base-low"))
                                    })
                                    .invisible()
                                    .group_hover(group, |s| s.visible())
                                    .child(control)
                            })),
                    )
            })
            .collect::<Vec<_>>();
        let plus = div()
            .id("desktop-tab-add")
            .flex_none()
            .size(px(24.))
            .rounded(px(5.))
            .flex()
            .justify_center()
            .items_center()
            .when(can_add, |b| {
                b.cursor_pointer()
                    .hover(|s| s.bg(color("--background-mod-normal")))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.new_desktop_tab(Route::default(), false, cx)
                    }))
            })
            .when(!can_add, |b| b.opacity(0.36))
            .child(icon("clips_plus", 16., "--interactive-icon-default"));
        div()
            .flex_1()
            .min_w(px(0.))
            .pl(px(tab_strip_left_inset(inset, self.rail_width())))
            .pr(px(28.))
            .flex()
            .items_center()
            .gap(px(4.))
            .child(search.occlude().flex_none().mr(px(4.)))
            .children(tabs)
            .child(
                self.with_tip(
                    "desktop-tab-add-tip",
                    Tip::shortcut(
                        dc_intl::tr("New Tab"),
                        if cfg!(target_os = "macos") {
                            "cmd+t"
                        } else {
                            "ctrl+t"
                        },
                        Side::Bottom,
                    ),
                    plus,
                    cx,
                )
                .occlude()
                .flex_none(),
            )
            .into_any_element()
    }
}

impl Root {
    // No additional ticker for the common single-tab case or while hidden.
    pub(super) fn update_desktop_tab_clock(&mut self, cx: &mut Context<Self>) {
        if !self.desktop_tabs_enabled
            || self.channel_tabs.clock_pending
            || !super::motion::window_visible()
        {
            return;
        }
        let Some(call) = self.call.as_ref().filter(|call| call.connected) else {
            return;
        };
        if !self.channel_tabs.tabs.iter().any(|tab| {
            tab.id != self.channel_tabs.active && tab.route.channel == Some(call.channel)
        }) {
            return;
        }
        self.channel_tabs.clock_pending = true;
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.channel_tabs.clock_pending = false;
                if super::motion::window_visible() {
                    if !super::regions::wake_kinds(cx, &[super::regions::Kind::Titlebar]) {
                        cx.notify();
                    }
                    this.update_desktop_tab_clock(cx);
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(id: Id) -> Route {
        Route {
            guild: Some(id / 10),
            channel: Some(id),
            ..Route::default()
        }
    }

    fn initial() -> ChannelTabsState {
        ChannelTabsState::restore(5, channel(11), None, |_| true)
    }

    #[test]
    fn re_enabling_preserves_pins_and_reuses_a_channel_opened_while_hidden() {
        let mut tabs = initial();
        let mut history = History::default();
        history.visit(channel(10), channel(11));
        let pinned = tabs.active;
        tabs.pin(pinned, &history);
        let second = tabs.open(channel(21), &history).unwrap();
        for _ in 0..6 {
            tabs.pause(&history);
            assert_eq!(tabs.resume(channel(11), &mut history), None);
            assert_eq!(tabs.active, pinned);
            assert_eq!(tabs.tabs.len(), 2);
        }
        tabs.pause(&history);
        assert_eq!(tabs.resume(channel(21), &mut history), None);
        assert_eq!(tabs.active, second);
        assert_eq!(tabs.tabs.len(), 2);
        assert!(tabs.tabs[0].pinned);
        assert!(tabs.tabs[0].history.can_go_back());
        tabs.pause(&history);
        assert_eq!(tabs.resume(channel(31), &mut history), None);
        assert_eq!(tabs.tabs.len(), 3);
        assert_eq!(tabs.tabs[2].route, channel(31));
        assert_eq!(tabs.tabs[0].route, channel(11));
    }

    #[test]
    fn a_full_strip_never_evicts_a_tab_when_reattached() {
        let mut tabs = initial();
        let mut history = History::default();
        for id in 12..20 {
            tabs.open(channel(id), &history).unwrap();
        }
        assert!(tabs.full());
        for tab in &mut tabs.tabs {
            tab.pinned = true;
        }
        let before = tabs.snapshot();
        tabs.pause(&history);
        assert_eq!(tabs.resume(channel(39), &mut history), Some(channel(11)));
        assert_eq!(tabs.snapshot().tabs, before.tabs);
    }

    #[test]
    fn opening_in_the_background_keeps_the_current_history_and_route() {
        let mut state = initial();
        let mut live = History::default();
        live.visit(Route::default(), channel(11));
        let first = state.active;
        let second = state.open(channel(21), &live).unwrap();
        assert_eq!(state.active, first);
        assert_eq!(state.tabs[0].route, channel(11));
        assert_eq!(state.select(second, &mut live), Some(channel(21)));
        live.visit(channel(21), channel(22));
        state.follow(channel(22), &mut live);
        assert_eq!(state.select(first, &mut live), Some(channel(11)));
        assert!(live.can_go_back());
        assert_eq!(state.select(second, &mut live), Some(channel(22)));
        assert_eq!(
            state.close(second, Close::One, &mut live),
            Some(channel(11))
        );
        assert_eq!(state.active, first);
    }

    #[test]
    fn pinned_navigation_preserves_the_old_tab_and_its_back_stack() {
        let mut state = initial();
        let mut live = History::default();
        let first = state.active;
        state.pin(first, &live);
        live.visit(channel(11), channel(21));
        state.follow(channel(21), &mut live);
        state.follow(channel(21), &mut live);
        assert_eq!(state.tabs.len(), 2);
        assert_ne!(state.active, first);
        assert!(state.tabs[0].pinned);
        assert!(live.can_go_back());
        assert_eq!(state.select(first, &mut live), Some(channel(11)));
        assert!(!live.can_go_back());
    }

    #[test]
    fn a_place_with_a_tab_opens_in_that_tab() {
        for pinned in [true, false] {
            let mut state = initial();
            let mut live = History::default();
            let first = state.active;
            if pinned {
                state.pin(first, &live);
            }
            let second = state.open(channel(21), &live).unwrap();
            state.select(second, &mut live);
            live.visit(channel(21), channel(22));
            state.follow(channel(22), &mut live);
            // A click on the channel of the first tab.
            live.visit(channel(22), channel(11));
            state.follow(channel(11), &mut live);
            assert_eq!(state.active, first);
            assert_eq!(state.tabs.len(), 2);
            assert_eq!(state.tabs[0].pinned, pinned);
            assert_eq!(state.tabs[1].route, channel(22));
            assert!(!live.can_go_back());
            // The second tab kept its place and its way back.
            assert_eq!(state.select(second, &mut live), Some(channel(22)));
            assert!(live.can_go_back());
            assert!(live.unvisit(channel(21)) && live.unvisit(channel(11)));
        }
    }

    #[test]
    fn a_step_back_stays_in_its_tab() {
        let mut state = initial();
        let mut live = History::default();
        live.visit(channel(11), channel(12));
        state.follow(channel(12), &mut live);
        state.open(channel(11), &live).unwrap();
        let active = state.active;
        // No visit is on record for the step.
        let mut stepped = History::default();
        state.follow(channel(11), &mut stepped);
        assert_eq!(state.active, active);
        assert_eq!(state.tabs[0].route, channel(11));
    }

    #[test]
    fn at_nine_tabs_pinned_navigation_unpins_without_evicting_another_tab() {
        let mut state = initial();
        let mut live = History::default();
        for i in 0..8 {
            assert!(state.open(channel(20 + i), &live).is_some());
        }
        assert!(state.open(channel(101), &live).is_none());
        let first = state.active;
        state.pin(first, &live);
        state.follow(channel(42), &mut live);
        assert!(state.full());
        assert_eq!(state.active, first);
        assert_eq!(state.tabs[0].route, channel(42));
        assert!(!state.tabs[0].pinned);
        assert_eq!(state.tabs[8].route, channel(27));
    }

    #[test]
    fn reordering_changes_positions_and_wraps_without_selecting_the_dragged_tab() {
        let mut state = initial();
        let mut live = History::default();
        let first = state.active;
        assert_eq!(state.step(false), None);
        let second = state.open(channel(12), &live).unwrap();
        let third = state.open(channel(13), &live).unwrap();
        assert_eq!(state.step(true), Some(third));
        state.reorder(third, first);
        assert_eq!(state.active, first);
        assert_eq!(state.step(true), Some(third));
        assert_eq!(state.step(false), Some(second));
        state.select(second, &mut live);
        assert_eq!(state.step(false), Some(third));
    }

    #[test]
    fn bulk_close_skips_pins_and_only_moves_focus_if_needed() {
        let mut state = initial();
        let mut live = History::default();
        let first = state.active;
        let second = state.open(channel(12), &live).unwrap();
        let third = state.open(channel(13), &live).unwrap();
        let fourth = state.open(channel(14), &live).unwrap();
        state.pin(third, &live);
        state.select(fourth, &mut live);
        assert_eq!(
            state.close(second, Close::Right, &mut live),
            Some(channel(12))
        );
        assert_eq!(state.active, second);
        assert!(state.index(third).is_some());
        assert_eq!(
            state.close(first, Close::Others, &mut live),
            Some(channel(11))
        );
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.close(third, Close::One, &mut live), None);
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.close(first, Close::One, &mut live), None);
        assert_eq!(state.active, first);
        assert_eq!(state.tabs.len(), 1);
    }

    #[test]
    fn saved_tabs_restore_selection_without_names_or_content_and_skip_missing_channels() {
        let mut state = initial();
        let mut history = History::default();
        let dm = Route {
            channel: Some(31),
            ..Route::default()
        };
        state.open(channel(21), &history);
        let direct = state.open(dm, &history).unwrap();
        state.pin(direct, &history);
        state.select(direct, &mut history);
        let encoded = serde_json::to_vec(&state.snapshot()).unwrap();
        let restored =
            ChannelTabsState::restore(5, dm, serde_json::from_slice(&encoded).ok(), |r| {
                r != channel(21)
            });
        assert_eq!(restored.tabs.len(), 2);
        assert_eq!(restored.active, restored.tabs[1].id);
        assert_eq!(restored.tabs[1].route, dm);
        assert!(restored.tabs[1].pinned);
        assert_ne!(storage_key(5), storage_key(6));
    }

    #[test]
    fn a_startup_link_uses_an_existing_tab_or_opens_one_without_losing_a_pin() {
        let mut state = initial();
        state.pin(state.active, &History::default());
        state.open(channel(12), &History::default());
        let existing = ChannelTabsState::restore(5, channel(12), Some(state.snapshot()), |_| true);
        assert_eq!(existing.tabs.len(), 2);
        assert_eq!(existing.active, existing.tabs[1].id);
        assert!(existing.tabs[0].pinned);
        let extra = ChannelTabsState::restore(5, channel(14), Some(state.snapshot()), |_| true);
        assert_eq!(extra.tabs.len(), 3);
        assert_eq!(extra.active, extra.tabs[2].id);
        assert!(extra.tabs[0].pinned);
    }

    #[test]
    fn losing_a_channel_removes_inactive_tabs_and_does_not_fork_the_active_pin() {
        let mut state = initial();
        let active = state.active;
        state.pin(active, &History::default());
        state.open(channel(12), &History::default());
        state.open(channel(13), &History::default());
        state.discard_missing(|r| r == channel(13));
        state.follow(channel(14), &mut History::default());
        assert_eq!(state.active, active);
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.tabs[0].route, channel(14));
        assert!(!state.tabs[0].pinned);
        assert_eq!(state.tabs[1].route, channel(13));
    }

    #[test]
    fn connected_duration_does_not_wrap_at_one_hour() {
        assert_eq!(duration_text(31), "0:31");
        assert_eq!(duration_text(3601), "1:00:01");
    }

    #[test]
    fn macos_traffic_light_inset_and_tab_strip_clear_history_buttons() {
        assert_eq!(super::super::macos_traffic_light_inset(true, false), 68.);
        assert_eq!(super::super::macos_traffic_light_inset(true, true), 0.);
        assert_eq!(super::super::macos_traffic_light_inset(false, false), 0.);

        for inset in [0., 68.] {
            for (rail_width, expected_offset) in [(64., 62.), (72., 66.), (80., 70.)] {
                let forward_right_edge = inset + (rail_width - 54.) / 2. + 54.;
                let left = tab_strip_left_inset(inset, rail_width);
                assert_eq!(left, inset + expected_offset);
                assert!(left > forward_right_edge);
            }
        }

        assert_eq!(tab_strip_reserved_width(true, 68.), 300.);
        assert_eq!(tab_strip_reserved_width(true, 0.), 232.);
        assert_eq!(tab_strip_reserved_width(false, 0.), 340.);
    }

    #[test]
    fn shifted_digits_match_both_explicit_shift_and_macos_folded_symbols() {
        for (idx, (digit, symbol)) in [
            ("1", "!"),
            ("2", "@"),
            ("3", "#"),
            ("4", "$"),
            ("5", "%"),
            ("6", "^"),
            ("7", "&"),
            ("8", "*"),
            ("9", "("),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(shifted_digit_index_for(false, true, digit), Some(idx));
            assert_eq!(shifted_digit_index_for(true, true, digit), Some(idx));
            assert_eq!(shifted_digit_index_for(true, false, symbol), Some(idx));
            assert_eq!(shifted_digit_index_for(false, false, symbol), None);
        }
        assert_eq!(shifted_digit_index_for(true, false, "1"), None);
        assert_eq!(shifted_digit_index_for(true, true, "0"), None);
    }

    #[test]
    fn macos_cmd_w_blocks_window_close_when_modal_or_layer_is_open() {
        assert_eq!(mac_close_tab_decision(true, false), MacCloseDecision::Blocked);
        assert_eq!(mac_close_tab_decision(true, true), MacCloseDecision::Blocked);
        assert_eq!(
            mac_close_tab_decision(false, true),
            MacCloseDecision::ClosedTab
        );
        assert_eq!(
            mac_close_tab_decision(false, false),
            MacCloseDecision::CloseWindow
        );
    }
}
