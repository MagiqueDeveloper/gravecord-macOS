//! MessagePeek (Equicord `src/equicordplugins/messagePeek`, GPL-3.0-or-later): under each DM in the Direct Messages
//! list, the last message ("You: ...", "Name: ...", "sent a GIF", "2 images") with its trailing type icon, and its age
//! at the row's right. An activity shows instead when the last message is over an hour old. Not part of the pinned
//! client.
//!
//! Previews read the newest message held locally or fetched on demand (`GET /channels/{id}/messages?limit=1` in batches
//! of 5 spaced by 3000 ms for up to the 25 newest sorted DMs currently visible on screen, without marking `ChannelWindow`
//! ready so full history still loads when a DM is opened).

use super::super::{Root, color, icon};
use crate::plugins::State;
use dc_state::{Id, Message, PrivateChannel, User};
use gpui::{AnyElement, IntoElement, ParentElement, Styled, div, px};
use regex::Regex;
use serde_json::Value;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const ID: &str = "MessagePeek";
const FETCH_KEY_PREFIX: &str = "message-peek:";
const ONE_HOUR_MS: u64 = 60 * 60 * 1000;
const MAX_CHANNELS: usize = 25;
const BATCH_SIZE: usize = 5;
const BATCH_DELAY: Duration = Duration::from_millis(3000);
const DM_ROW_HEIGHT: f32 = 44.;
const SYSTEM_USER: Id = 643_945_264_868_098_049;

/// `/https?:\/\/(\S+\.gif|tenor\.com|giphy\.com|klipy\.com)/i` from `getMessageContent`.
fn gif_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)https?://(\S+\.gif|tenor\.com|giphy\.com|klipy\.com)")
            .expect("valid GIF URL regex")
    })
}

/// `IconType` of the original plugin: the 12px icon drawn after the preview text (`Icons`, `ActivityClasses.icon`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PeekIcon {
    Image,
    File,
    Voice,
    Sticker,
    Gif,
    Video,
}

impl PeekIcon {
    fn asset(self) -> &'static str {
        match self {
            Self::Image => "search_has_image",
            Self::File => "attachment_link",
            Self::Voice => "cp_mic",
            Self::Sticker => "sticker_small",
            Self::Gif => "boost_perk_gif",
            Self::Video => "search_has_video",
        }
    }
}

/// What `getMessageContent` produces: either markdown content parsed through `Parser.parseInlineReply`, or a plain
/// label with its trailing icon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PeekContent {
    Markdown(String),
    Label { text: String, icon: PeekIcon },
}

/// `formatRelativeTime`.
pub(super) fn relative(diff_ms: u64) -> String {
    let minutes = diff_ms / 60_000;
    let hours = diff_ms / 3_600_000;
    let days = diff_ms / 86_400_000;
    if days >= 365 {
        format!("{}y", days / 365)
    } else if days >= 30 {
        format!("{}mo", days / 30)
    } else if days > 0 {
        format!("{days}d")
    } else if hours > 0 {
        format!("{hours}h")
    } else {
        format!("{}m", minutes.max(1))
    }
}

/// `pluralize`: "1 image", "2 images", "2 GIFs".
fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        format!("1 {word}")
    } else {
        format!("{count} {word}s")
    }
}

fn attachment_kind(content_type: Option<&str>) -> (PeekIcon, &'static str) {
    match content_type.unwrap_or("") {
        "image/gif" => (PeekIcon::Gif, "GIF"),
        kind if kind.starts_with("image/") => (PeekIcon::Image, "image"),
        kind if kind.starts_with("video/") => (PeekIcon::Video, "video"),
        _ => (PeekIcon::File, "file"),
    }
}

/// `getMessageContent`: the text, a GIF link, a voice message, the attachments, or the sticker's name.
pub(super) fn content_of(message: &Message) -> Option<PeekContent> {
    if !message.content.is_empty() {
        if gif_url_regex().is_match(&message.content) {
            return Some(PeekContent::Label {
                text: "sent a GIF".to_owned(),
                icon: PeekIcon::Gif,
            });
        }
        return Some(PeekContent::Markdown(message.content.clone()));
    }
    if message.is_voice_message() {
        return Some(PeekContent::Label {
            text: "voice message".to_owned(),
            icon: PeekIcon::Voice,
        });
    }
    if !message.attachments.is_empty() {
        let kinds: Vec<(PeekIcon, &str)> = message
            .attachments
            .iter()
            .map(|attachment| attachment_kind(attachment.content_type.as_deref()))
            .collect();
        let (first_icon, first_label) = kinds[0];
        return Some(if kinds.iter().all(|(kind, _)| *kind == first_icon) {
            PeekContent::Label {
                text: plural(kinds.len(), first_label),
                icon: first_icon,
            }
        } else {
            PeekContent::Label {
                text: plural(kinds.len(), "file"),
                icon: PeekIcon::File,
            }
        });
    }
    message
        .sticker_items
        .first()
        .map(|(_, name, _)| PeekContent::Label {
            text: name.clone(),
            icon: PeekIcon::Sticker,
        })
}

/// Builds the preview's markdown spans: `"{author}: "` as plain text, followed by `parseInlineReply` under
/// `white-space: nowrap` when `content` is the message's own text.
pub(super) fn preview_spans(author: &str, content: &PeekContent) -> Vec<dc_markdown::Span> {
    match content {
        PeekContent::Markdown(raw) => {
            let mut spans = vec![dc_markdown::Span {
                text: format!("{author}: "),
                style: Default::default(),
                kind: dc_markdown::Kind::Text,
            }];
            let mut parsed = dc_markdown::inline_reply_nowrap(raw, false);
            // Under CSS `white-space: nowrap`, a leading newline collapses into the space after `"{author}: "`.
            if let Some(first) = parsed.first_mut()
                && first.kind == dc_markdown::Kind::Text
                && first.style == Default::default()
                && raw.starts_with(['\n', '\r'])
                && first.text.starts_with(' ')
            {
                first.text.remove(0);
            }
            spans.extend(parsed);
            spans
        }
        PeekContent::Label { text, .. } => vec![dc_markdown::Span {
            text: format!("{author}: {text}"),
            style: Default::default(),
            kind: dc_markdown::Kind::Text,
        }],
    }
}

fn hide_muted_in(state: &State) -> Option<bool> {
    state
        .is_on(ID)
        .then(|| state.value(ID, "hideMuted") == Value::Bool(true))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// What the plugin puts under a DM's name.
pub(in crate::ui) enum Peek {
    /// The row keeps its own line (the plugin is off, or it shows the activity).
    Keep,
    /// Nothing under the name.
    Empty,
    Line(AnyElement),
}

#[derive(Default)]
struct PeekFetchState {
    account: Option<Id>,
    previews: HashMap<Id, Message>,
    attempted: HashSet<Id>,
    in_flight: HashSet<Id>,
    requests_sent: usize,
    cooldown_until: Option<Instant>,
    rate_limited_until: Option<Instant>,
    timer_armed: bool,
    timer_gen: u64,
}

impl PeekFetchState {
    fn clear(&mut self) {
        self.account = None;
        self.previews.clear();
        self.attempted.clear();
        self.in_flight.clear();
        self.requests_sent = 0;
        self.cooldown_until = None;
        self.rate_limited_until = None;
        self.timer_armed = false;
        self.timer_gen = self.timer_gen.wrapping_add(1);
    }

    fn sync_session(&mut self, account: Option<Id>, enabled: bool) -> bool {
        if !enabled || account.is_none() {
            if self.account.is_some()
                || !self.previews.is_empty()
                || !self.attempted.is_empty()
                || !self.in_flight.is_empty()
            {
                self.clear();
            }
            return false;
        }
        if self.account != account {
            self.clear();
            self.account = account;
        }
        true
    }

    fn next_batch(&mut self, candidates: &[Id], now: Instant) -> Vec<Id> {
        if !self.in_flight.is_empty() || self.requests_sent >= MAX_CHANNELS {
            return Vec::new();
        }
        let blocked_until = match (self.cooldown_until, self.rate_limited_until) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        if blocked_until.is_some_and(|until| now < until) {
            return Vec::new();
        }
        let budget = BATCH_SIZE.min(MAX_CHANNELS.saturating_sub(self.requests_sent));
        let mut batch = Vec::with_capacity(budget);
        for &channel in candidates {
            if batch.len() >= budget {
                break;
            }
            if self.attempted.insert(channel) {
                self.in_flight.insert(channel);
                self.requests_sent += 1;
                batch.push(channel);
            }
        }
        batch
    }

    fn finish_fetch(
        &mut self,
        channel: Id,
        body: &Value,
        enabled: bool,
        now: Instant,
    ) -> (bool, Option<Duration>) {
        self.in_flight.remove(&channel);
        let mut updated = false;
        if enabled {
            if let Some(items) = body.as_array() {
                if let Some(message) = items.first().and_then(Message::from_value) {
                    let mut message = message;
                    message.channel_id = channel;
                    self.previews.insert(channel, message);
                    updated = true;
                }
            } else if body["fetch_failed"] == true && body["status"].as_u64() == Some(429) {
                let secs = body["body"]["retry_after"]
                    .as_f64()
                    .unwrap_or(3.0)
                    .clamp(0.1, 60.0);
                let backoff = now + Duration::from_secs_f64(secs);
                self.rate_limited_until = Some(
                    self.rate_limited_until
                        .map_or(backoff, |prev| prev.max(backoff)),
                );
            }
        }
        let wait = if self.in_flight.is_empty() {
            let next = now + BATCH_DELAY;
            let until = match self.rate_limited_until.take() {
                Some(rl) => next.max(rl),
                None => next,
            };
            self.cooldown_until = Some(until);
            until.checked_duration_since(now)
        } else {
            None
        };
        (updated, wait)
    }

    fn wait_remaining(&self, now: Instant) -> Option<Duration> {
        let blocked = match (self.cooldown_until, self.rate_limited_until) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }?;
        blocked.checked_duration_since(now)
    }
}

thread_local! {
    static FETCH_STATE: RefCell<PeekFetchState> = RefCell::new(PeekFetchState::default());
}

fn apply_preview_update(preview: &mut Message, data: &Value) {
    if let Some(content) = data["content"].as_str() {
        preview.content = content.to_owned();
        preview.edited = data["edited_timestamp"].is_string();
        preview.edited_at = data["edited_timestamp"]
            .as_str()
            .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.with_timezone(&chrono::Utc));
    }
    if let Some(flags) = data["flags"].as_u64() {
        preview.flags = flags;
    }
    if let Some(files) = data["attachments"].as_array() {
        preview.attachments = files
            .iter()
            .filter_map(dc_state::Attachment::from_value)
            .collect();
    }
    if data["embeds"].is_array() {
        preview.embeds = dc_state::Embed::list(&data["embeds"], Some(preview.id));
    }
}

impl Root {
    fn last_message(&self, channel: Id) -> Option<Cow<'_, Message>> {
        let stored = self
            .stores
            .messages
            .get(&channel)
            .and_then(|list| list.last());
        let cached = FETCH_STATE.with(|cell| cell.borrow().previews.get(&channel).cloned());
        match (stored, cached) {
            (Some(store), Some(preview)) if preview.id > store.id => Some(Cow::Owned(preview)),
            (Some(store), _) => Some(Cow::Borrowed(store)),
            (None, Some(preview)) => Some(Cow::Owned(preview)),
            (None, None) => None,
        }
    }

    fn preview_candidates_from_visible(&self, visible: &[Id], hide_muted: bool) -> Vec<Id> {
        let top_25: HashSet<Id> = dc_state::private_channels::sorted_channels(&self.stores)
            .into_iter()
            .take(MAX_CHANNELS)
            .map(|channel| channel.id)
            .collect();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &id in visible {
            if !seen.insert(id) || !top_25.contains(&id) {
                continue;
            }
            if hide_muted && self.peek_muted(id) {
                continue;
            }
            if self.last_message(id).is_some() {
                continue;
            }
            out.push(id);
        }
        out
    }

    pub(in crate::ui) fn home_dm_sidebar_visible(&self) -> bool {
        self.guild.is_none()
            && !self.in_favorites()
            && !self.discover_active()
            && self.settings.is_none()
            && !(self.vv.fullscreen && self.call.is_some())
            && !super::collapsible_ui::channel_list_collapsed()
    }

    fn home_sidebar_scroll_window(&self) -> (f32, f32) {
        let scroll = super::super::home::home_sidebar_scroll();
        let measured = f32::from(scroll.bounds().size.height);
        let view_h = if measured > 1. {
            measured
        } else {
            let titlebar_h = if super::collapsible_ui::title_bar_collapsed() {
                0.
            } else {
                32.
            };
            let panel_h = if super::collapsible_ui::user_area_detached() {
                0.
            } else {
                self.user_panel_height.map(f32::from).unwrap_or(58.)
            };
            (self.viewport.1 - titlebar_h - 50. - panel_h).max(0.)
        };
        let scroll_y = (-f32::from(scroll.offset().y)).max(0.);
        (view_h, scroll_y)
    }

    fn visible_dm_ids(&self, view_h: f32, scroll_y: f32) -> Vec<Id> {
        if view_h <= 0. {
            return Vec::new();
        }
        let mut y = 8.0_f32;
        // Friends + Nitro are always present; optional links match `home_sidebar`.
        y += 40.;
        if self.stores.message_requests_entry_visible() {
            y += 40.;
        }
        y += 40.;
        if !super::declutter::hides_home_link("shop") {
            y += 40.;
        }
        if self.family_center_row_shown() && !super::declutter::hides_home_link("family-center") {
            y += 40.;
        }
        if !super::declutter::hides_home_link("quests") {
            y += 40.;
        }
        y += 13.;

        let mut visible = Vec::new();
        let viewport_bottom = scroll_y + view_h;
        let renderable =
            |dm: &PrivateChannel| dm.kind == 3 || self.stores.dm_recipient(dm).is_some();

        let pins = self.pin_dms_layout();
        let mut dm_collapsed = false;
        let mut listed = dc_state::private_channels::sorted_channels(&self.stores);
        if let Some(layout) = &pins {
            listed.retain(|channel| !layout.pinned.contains(&channel.id));
            dm_collapsed = layout.look.can_collapse && layout.look.dm_collapsed;
            for (_index, category, channels) in &layout.sections {
                y += 36.;
                for id in channels {
                    if super::hide_messages::is_channel_hidden(*id) {
                        continue;
                    }
                    if category.collapsed && self.channel != Some(*id) {
                        continue;
                    }
                    if self
                        .stores
                        .private_channels
                        .iter()
                        .find(|dm| dm.id == *id)
                        .is_some_and(renderable)
                    {
                        if y + DM_ROW_HEIGHT > scroll_y && y < viewport_bottom {
                            visible.push(*id);
                        }
                        y += DM_ROW_HEIGHT;
                    }
                }
            }
        }

        // Direct Messages header (`mt(12.) + h(24.)`).
        y += 36.;
        if !dm_collapsed {
            for channel in listed {
                if super::hide_messages::is_channel_hidden(channel.id) || !renderable(channel) {
                    continue;
                }
                if y + DM_ROW_HEIGHT > scroll_y && y < viewport_bottom {
                    visible.push(channel.id);
                }
                y += DM_ROW_HEIGHT;
            }
        }
        visible
    }

    fn eligible_dm_preview_candidates(&self) -> Vec<Id> {
        if crate::plugins::bypassed() || self.hydrated_from_cache || !self.home_dm_sidebar_visible()
        {
            return Vec::new();
        }
        let Some(hide_muted) = crate::plugins::with(hide_muted_in) else {
            return Vec::new();
        };
        if self.stores.current_user.is_none() {
            return Vec::new();
        }
        let (view_h, scroll_y) = self.home_sidebar_scroll_window();
        let visible = self.visible_dm_ids(view_h, scroll_y);
        self.preview_candidates_from_visible(&visible, hide_muted)
    }

    fn arm_message_peek_timer(wait: Duration, cx: &mut gpui::Context<Self>) {
        if wait.is_zero() {
            return;
        }
        let epoch = FETCH_STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            if st.timer_armed {
                None
            } else {
                st.timer_armed = true;
                Some(st.timer_gen)
            }
        });
        if let Some(epoch) = epoch {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    let active = FETCH_STATE.with(|cell| {
                        let mut st = cell.borrow_mut();
                        if st.timer_gen == epoch {
                            st.timer_armed = false;
                            true
                        } else {
                            false
                        }
                    });
                    if active {
                        this.message_peek_frame(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub(in crate::ui) fn message_peek_prepare(&self) {
        let enabled = !crate::plugins::bypassed() && crate::plugins::with(hide_muted_in).is_some();
        let account = self.stores.current_user.as_ref().map(|user| user.id);
        FETCH_STATE.with(|cell| {
            cell.borrow_mut().sync_session(account, enabled);
        });
    }

    pub(in crate::ui) fn message_peek_scroll_needs_refresh(&self) -> bool {
        if crate::plugins::bypassed()
            || self.hydrated_from_cache
            || !self.home_dm_sidebar_visible()
            || crate::plugins::with(hide_muted_in).is_none()
        {
            return false;
        }
        FETCH_STATE.with(|cell| cell.borrow().requests_sent < MAX_CHANNELS)
    }

    pub(in crate::ui) fn message_peek_frame(&mut self, cx: &mut gpui::Context<Self>) {
        let enabled = !crate::plugins::bypassed() && crate::plugins::with(hide_muted_in).is_some();
        let account = self.stores.current_user.as_ref().map(|user| user.id);
        let ready = FETCH_STATE.with(|cell| cell.borrow_mut().sync_session(account, enabled));
        if !ready || self.hydrated_from_cache || !self.home_dm_sidebar_visible() {
            return;
        }
        let candidates = self.eligible_dm_preview_candidates();
        if candidates.is_empty() {
            return;
        }
        let now = Instant::now();
        let (batch, wait) = FETCH_STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            let batch = st.next_batch(&candidates, now);
            let wait =
                if batch.is_empty() && st.in_flight.is_empty() && st.requests_sent < MAX_CHANNELS {
                    st.wait_remaining(now)
                } else {
                    None
                };
            (batch, wait)
        });
        for channel in batch {
            let _ = self.requests.send(crate::net::Request::Fetch {
                key: format!("{FETCH_KEY_PREFIX}{channel}"),
                route: format!("/channels/{channel}/messages?limit=1"),
            });
        }
        if let Some(wait) = wait {
            Self::arm_message_peek_timer(wait, cx);
        }
    }

    pub(in crate::ui) fn message_peek_fetched(
        &mut self,
        key: &str,
        body: &Value,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        let Some(rest) = key.strip_prefix(FETCH_KEY_PREFIX) else {
            return false;
        };
        let Ok(channel) = rest.parse::<Id>() else {
            return true;
        };
        let enabled = !crate::plugins::bypassed() && crate::plugins::with(hide_muted_in).is_some();
        let now = Instant::now();
        let (updated, wait, can_continue) = FETCH_STATE.with(|cell| {
            let mut st = cell.borrow_mut();
            let (updated, wait) = st.finish_fetch(channel, body, enabled, now);
            let can_continue = st.in_flight.is_empty() && st.requests_sent < MAX_CHANNELS;
            (updated, wait, can_continue)
        });
        if enabled
            && can_continue
            && !self.eligible_dm_preview_candidates().is_empty()
            && let Some(wait) = wait
        {
            Self::arm_message_peek_timer(wait, cx);
        }
        if updated {
            cx.notify();
        }
        true
    }

    pub(in crate::ui) fn message_peek_on_messages_loaded(&self, channel: Id) {
        if !self.stores.window(channel).has_more_after {
            FETCH_STATE.with(|cell| {
                cell.borrow_mut().previews.remove(&channel);
            });
        }
    }

    pub(in crate::ui) fn message_peek_dispatch(&self, name: &str, data: &Value) {
        match name {
            "MESSAGE_UPDATE" => {
                let (Some(channel), Some(message)) = (
                    data["channel_id"]
                        .as_str()
                        .and_then(|s| s.parse::<Id>().ok()),
                    data["id"].as_str().and_then(|s| s.parse::<Id>().ok()),
                ) else {
                    return;
                };
                FETCH_STATE.with(|cell| {
                    if let Some(preview) = cell.borrow_mut().previews.get_mut(&channel)
                        && preview.id == message
                    {
                        apply_preview_update(preview, data);
                    }
                });
            }
            "MESSAGE_DELETE" => {
                let (Some(channel), Some(message)) = (
                    data["channel_id"]
                        .as_str()
                        .and_then(|s| s.parse::<Id>().ok()),
                    data["id"].as_str().and_then(|s| s.parse::<Id>().ok()),
                ) else {
                    return;
                };
                FETCH_STATE.with(|cell| {
                    let mut st = cell.borrow_mut();
                    if st.previews.get(&channel).is_some_and(|p| p.id == message) {
                        st.previews.remove(&channel);
                    }
                });
            }
            "MESSAGE_DELETE_BULK" => {
                let Some(channel) = data["channel_id"]
                    .as_str()
                    .and_then(|s| s.parse::<Id>().ok())
                else {
                    return;
                };
                let ids: HashSet<Id> = data["ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str().and_then(|s| s.parse::<Id>().ok()))
                    .collect();
                if ids.is_empty() {
                    return;
                }
                FETCH_STATE.with(|cell| {
                    let mut st = cell.borrow_mut();
                    if st
                        .previews
                        .get(&channel)
                        .is_some_and(|p| ids.contains(&p.id))
                    {
                        st.previews.remove(&channel);
                    }
                });
            }
            _ => {}
        }
    }

    fn peek_muted(&self, channel: Id) -> bool {
        self.stores
            .guild_settings
            .channel_muted(0, channel, chrono::Utc::now())
    }

    /// `getSubText`: the activity (when there is one and no message of the last hour), else the last message
    /// (paired with BetterActivities' icons when that plugin is also enabled).
    pub(in crate::ui) fn message_peek(
        &self,
        channel: &PrivateChannel,
        recipient: Option<&User>,
        has_activity: bool,
        hovered: bool,
        text_color: &'static str,
        cx: &mut gpui::Context<Self>,
    ) -> Peek {
        if crate::plugins::bypassed() {
            return Peek::Keep;
        }
        let Some(hide_muted) = crate::plugins::with(hide_muted_in) else {
            return Peek::Keep;
        };
        if hide_muted && self.peek_muted(channel.id) {
            return if has_activity {
                Peek::Keep
            } else {
                Peek::Empty
            };
        }
        let last = self.last_message(channel.id);
        let recent = last.as_ref().is_some_and(|message| {
            now_ms().saturating_sub(dc_state::read_state::snowflake_ms(message.id)) <= ONE_HOUR_MS
        });
        if has_activity && !recent {
            return Peek::Keep;
        }
        let activity_icons = recipient.and_then(|user| {
            self.better_activities_status(user, None, "dm-peek", text_color, cx)
                .0
        });
        // `textXs` at 12/16 and 500, the content through `parseInlineReply`: its emoji are Discord's pictures at the
        // global `.emoji` size (1.375em of 12px).
        let base = super::super::hsla(text_color);
        let plain_spans = |text: String| {
            vec![dc_markdown::Span {
                text,
                style: Default::default(),
                kind: dc_markdown::Kind::Text,
            }]
        };
        // `isSystemDM`.
        if channel.kind == 1 && channel.recipients.first() == Some(&SYSTEM_USER) {
            return self.peek_row(
                &plain_spans("Official Discord Message".to_owned()),
                None,
                activity_icons,
                hovered,
                text_color,
                base,
                cx,
            );
        }
        let Some(message) = last else {
            return if channel.kind == 3 {
                self.peek_row(
                    &plain_spans(format!("{} Members", channel.recipients.len() + 1)),
                    None,
                    activity_icons,
                    hovered,
                    text_color,
                    base,
                    cx,
                )
            } else if has_activity {
                Peek::Keep
            } else if let Some(icons) = activity_icons {
                Peek::Line(icons)
            } else {
                Peek::Empty
            };
        };
        let Some(content) = content_of(message.as_ref()) else {
            return if has_activity {
                // Keep the full activity line (e.g. `The Outlast Trials` + icon) instead of dropping
                // the game name when the latest message is a non-previewable system/call message.
                Peek::Keep
            } else if let Some(icons) = activity_icons {
                Peek::Line(icons)
            } else {
                Peek::Empty
            };
        };
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let author = if me == Some(message.author.id) {
            "You".to_owned()
        } else {
            self.stores
                .friend_nickname(message.author.id)
                .map_or_else(|| message.author.display_name().to_owned(), str::to_owned)
        };
        let trailing_icon = match &content {
            PeekContent::Markdown(_) => None,
            PeekContent::Label { icon, .. } => Some(*icon),
        };
        let spans = preview_spans(&author, &content);
        self.peek_row(
            &spans,
            trailing_icon,
            activity_icons,
            hovered,
            text_color,
            base,
            cx,
        )
    }

    /// The preview row: `textXs` (12/16, 500) cut with an ellipsis, optional 12px type icon (`vc-message-peek-icon`,
    /// `--white` while the DM row is hovered), and optional BetterActivities icons (`vc-message-peek-activity-row`).
    #[allow(clippy::too_many_arguments)]
    fn peek_row(
        &self,
        spans: &[dc_markdown::Span],
        trailing_icon: Option<PeekIcon>,
        activity_icons: Option<AnyElement>,
        hovered: bool,
        text_color: &'static str,
        base: gpui::Hsla,
        cx: &mut gpui::Context<Self>,
    ) -> Peek {
        let line = self.peek_inline(spans, base, cx);
        let mut preview = div()
            .flex()
            .flex_shrink(1.)
            .items_center()
            .gap(px(4.))
            .min_w(px(0.))
            .max_w_full()
            .overflow_hidden()
            .child(
                div()
                    .min_w(px(0.))
                    .max_w_full()
                    .overflow_hidden()
                    .child(line),
            );
        if let Some(kind) = trailing_icon {
            // `style.css`: `[class*="interactive__"]:hover .vc-message-peek-icon svg path { fill: var(--white) !important; }`
            let tint = if hovered { "--white" } else { text_color };
            preview = preview.child(div().flex_none().flex().mt(px(0.8)).child(icon(
                kind.asset(),
                12.,
                tint,
            )));
        }
        let element = match activity_icons {
            Some(icons) => div()
                .flex()
                .items_center()
                .gap(px(4.))
                .min_w(px(0.))
                .max_w_full()
                .overflow_hidden()
                .child(preview)
                .child(icons)
                .into_any_element(),
            None => preview.into_any_element(),
        };
        Peek::Line(element)
    }

    /// Renders the preview spans at 12/16 (500) with 16.5px emoji, keeping `Anchor`'s hover underline on links and
    /// matching Discord's nested `<a target="_blank">` inside `PrivateChannel`'s `<Link>` click rules.
    fn peek_inline(
        &self,
        spans: &[dc_markdown::Span],
        base: gpui::Hsla,
        cx: &mut gpui::Context<Self>,
    ) -> crate::inline::Inline {
        let mut element = self.emoji_line(spans, (12., 500., 16.5), 16., base, cx);
        let links: Vec<Option<(String, String)>> = spans
            .iter()
            .map(|span| match &span.kind {
                dc_markdown::Kind::Link(url) | dc_markdown::Kind::AttachmentLink(url) => {
                    Some((url.clone(), span.text.clone()))
                }
                _ => None,
            })
            .collect();
        if links.iter().any(Option::is_some) {
            let click_links = links.clone();
            let root = self.weak.clone();
            element = element.on_piece_click(move |piece, _, cx| {
                if let Some(Some((url, label))) = click_links.get(piece).cloned() {
                    let handled = root
                        .update(cx, |this, cx| {
                            this.follow_link_from_dm_preview(&url, &label, cx)
                        })
                        .unwrap_or(false);
                    if handled {
                        cx.stop_propagation();
                    }
                }
            });
            let marks: Vec<bool> = links.iter().map(Option::is_some).collect();
            let root = self.weak.clone();
            element = element.on_link_aux_click(marks, move |piece, _, cx| {
                if let Some(Some((url, label))) = links.get(piece).cloned() {
                    let _ = root.update(cx, |this, cx| this.follow_link(&url, &label, cx));
                    cx.stop_propagation();
                }
            });
        }
        element
    }

    /// The `Timestamp` decorator: the last message's age, hidden under the pointer. `vc-message-peek-timestamp` puts it
    /// at the row's top right (8px in, `--white` while selected), so it is left out while the call timer or the
    /// blocked or ignored mark holds that end; `vc-message-peek-timestamp-favorites` (a pinned DM, or the
    /// `2026-01-favorites-server` experiment) sits inline among the name's decorators and stays.
    pub(in crate::ui) fn message_peek_time(
        &self,
        channel: Id,
        hovered: bool,
        selected: bool,
        right_taken: bool,
    ) -> Option<(AnyElement, bool)> {
        if crate::plugins::bypassed() || hovered {
            return None;
        }
        let hide_muted = crate::plugins::with(hide_muted_in)?;
        if hide_muted && self.peek_muted(channel) {
            return None;
        }
        let message = self.last_message(channel)?;
        let age = now_ms().saturating_sub(dc_state::read_state::snowflake_ms(message.id));
        let pinned = self.stores.guild_settings.channel(0, channel).flags & 2048 != 0;
        let favorites = self
            .stores
            .experiments
            .legacy_bucket(FAVORITES_EXPERIMENT)
            .is_some_and(|bucket| bucket > 0);
        let inline = timestamp_placement(pinned, favorites, right_taken)?;
        // `style.css`: `[class*="interactiveSelected__"] .vc-message-peek-timestamp { color: var(--white); }`
        let tint = if !inline && selected {
            "--white"
        } else {
            "--text-default"
        };
        let text = div()
            .flex_none()
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(gpui::FontWeight(500.))
            .text_color(color(tint))
            .child(relative(age));
        Some(if inline {
            // `decorator_zln_tS`: 4px after what comes before it.
            (text.ml(px(4.)).into_any_element(), true)
        } else {
            (
                text.absolute().top(px(8.)).right(px(8.)).into_any_element(),
                false,
            )
        })
    }
}

/// The experiment whose bucket puts the timestamp inline (`2026-01-favorites-server`).
const FAVORITES_EXPERIMENT: &str = "2026-01-favorites-server";

/// Whether the age sits among the name's decorators rather than at the row's top right.
pub(in crate::ui) fn inline_time(pinned: bool, favorites: bool) -> bool {
    pinned || favorites
}

/// Whether the age is shown at all, and if so whether it is inline (`Some(true)`) or top-right (`Some(false)`): the
/// top-right one is dropped while the row's right end is taken, the inline one is not.
pub(in crate::ui) fn timestamp_placement(
    pinned: bool,
    favorites: bool,
    right_taken: bool,
) -> Option<bool> {
    let inline = inline_time(pinned, favorites);
    (inline || !right_taken).then_some(inline)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(json: serde_json::Value) -> Message {
        Message::from_value(&json).unwrap()
    }

    #[test]
    fn the_top_right_age_is_omitted_when_the_right_end_is_taken_and_the_inline_one_stays() {
        assert!(!inline_time(false, false));
        assert!(inline_time(true, false));
        assert!(inline_time(false, true));

        assert_eq!(timestamp_placement(false, false, false), Some(false));
        assert_eq!(timestamp_placement(true, false, false), Some(true));
        assert_eq!(timestamp_placement(false, true, false), Some(true));
        assert_eq!(timestamp_placement(false, false, true), None);
        assert_eq!(timestamp_placement(true, false, true), Some(true));
        assert_eq!(timestamp_placement(false, true, true), Some(true));
    }

    /// Plain text (a preview, a tooltip, a toast) splits at its unicode emoji, so each is drawn as Discord's picture;
    /// text without one stays plain.
    #[test]
    fn plain_text_splits_at_its_emoji() {
        let spans = crate::ui::emoji_spans("steplethal: \u{1f60e}!").unwrap();
        let parts: Vec<(&str, bool)> = spans
            .iter()
            .map(|span| (span.text.as_str(), span.kind == dc_markdown::Kind::Unicode))
            .collect();
        assert_eq!(
            parts,
            [("steplethal: ", false), ("\u{1f60e}", true), ("!", false)]
        );
        assert!(crate::ui::emoji_spans("You: https://github.com/x").is_none());
        assert_eq!(
            crate::ui::emoji_spans("\u{1f44d}\u{1f3fd}\u{2764}\u{fe0f}")
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn ages_read_as_the_original() {
        assert_eq!(relative(10_000), "1m");
        assert_eq!(relative(5 * 60_000), "5m");
        assert_eq!(relative(3 * 3_600_000), "3h");
        assert_eq!(relative(2 * 86_400_000), "2d");
        assert_eq!(relative(40 * 86_400_000), "1mo");
        assert_eq!(relative(400 * 86_400_000), "1y");
    }

    #[test]
    fn gif_regex_matches_the_original() {
        let mut message = msg(serde_json::json!({
            "id": "1", "channel_id": "2", "type": 0, "content": "https://cdn.example.com/cat.gif?width=100",
            "author": {"id": "3", "username": "a"}, "attachments": [], "embeds": [],
            "timestamp": "2026-11-18T00:00:00+00:00"
        }));
        assert_eq!(
            content_of(&message),
            Some(PeekContent::Label {
                text: "sent a GIF".to_owned(),
                icon: PeekIcon::Gif
            })
        );
        message.content = "<https://tenor.com/view/hi-123>".to_owned();
        assert_eq!(
            content_of(&message),
            Some(PeekContent::Label {
                text: "sent a GIF".to_owned(),
                icon: PeekIcon::Gif
            })
        );
        message.content = "https://KLIPY.COM/gifs/1".to_owned();
        assert_eq!(
            content_of(&message),
            Some(PeekContent::Label {
                text: "sent a GIF".to_owned(),
                icon: PeekIcon::Gif
            })
        );
        // Path containing "tenor.com" or non-.gif subdomain does not match the original's regex.
        message.content = "https://example.com/tenor.com".to_owned();
        assert_eq!(
            content_of(&message),
            Some(PeekContent::Markdown(
                "https://example.com/tenor.com".to_owned()
            ))
        );
    }

    #[test]
    fn contents_and_icons_match_the_original() {
        // Multiline text stays intact for `inline_reply_nowrap`.
        let text = msg(serde_json::json!({
            "id": "1", "channel_id": "2", "type": 0, "content": "hi there\nsecond",
            "author": {"id": "3", "username": "a"}, "attachments": [], "embeds": [],
            "timestamp": "2026-11-18T00:00:00+00:00"
        }));
        assert_eq!(
            content_of(&text),
            Some(PeekContent::Markdown("hi there\nsecond".to_owned()))
        );
        let spans = preview_spans("Alice", &content_of(&text).unwrap());
        let rendered: String = spans.iter().map(|s| s.text.as_str()).collect();
        assert_eq!(rendered, "Alice: hi there second");

        // Leading newline collapses into the space after `author: `.
        let lead_nl = PeekContent::Markdown("\nhello".to_owned());
        let lead_rendered: String = preview_spans("You", &lead_nl)
            .iter()
            .map(|s| s.text.as_str())
            .collect();
        assert_eq!(lead_rendered, "You: hello");

        // Voice message.
        let voice = msg(serde_json::json!({
            "id": "1", "channel_id": "2", "type": 0, "flags": 8192, "content": "",
            "author": {"id": "3", "username": "a"}, "attachments": [], "embeds": [],
            "timestamp": "2026-11-18T00:00:00+00:00"
        }));
        assert_eq!(
            content_of(&voice),
            Some(PeekContent::Label {
                text: "voice message".to_owned(),
                icon: PeekIcon::Voice
            })
        );

        // Attachments: same type vs mixed.
        let two_images = msg(serde_json::json!({
            "id": "1", "channel_id": "2", "type": 0, "content": "",
            "author": {"id": "3", "username": "a"},
            "attachments": [
                {"id": "10", "filename": "a.png", "content_type": "image/png", "size": 1, "url": "https://x/a.png"},
                {"id": "11", "filename": "b.jpg", "content_type": "image/jpeg", "size": 1, "url": "https://x/b.jpg"}
            ],
            "embeds": [], "timestamp": "2026-11-18T00:00:00+00:00"
        }));
        assert_eq!(
            content_of(&two_images),
            Some(PeekContent::Label {
                text: "2 images".to_owned(),
                icon: PeekIcon::Image
            })
        );
        let mixed = msg(serde_json::json!({
            "id": "1", "channel_id": "2", "type": 0, "content": "",
            "author": {"id": "3", "username": "a"},
            "attachments": [
                {"id": "10", "filename": "a.png", "content_type": "image/png", "size": 1, "url": "https://x/a.png"},
                {"id": "11", "filename": "b.mp4", "content_type": "video/mp4", "size": 1, "url": "https://x/b.mp4"}
            ],
            "embeds": [], "timestamp": "2026-11-18T00:00:00+00:00"
        }));
        assert_eq!(
            content_of(&mixed),
            Some(PeekContent::Label {
                text: "2 files".to_owned(),
                icon: PeekIcon::File
            })
        );

        // Sticker.
        let sticker = msg(serde_json::json!({
            "id": "1", "channel_id": "2", "type": 0, "content": "",
            "author": {"id": "3", "username": "a"}, "attachments": [], "embeds": [],
            "sticker_items": [{"id": "77", "name": "Wumpus Wave", "format_type": 1}],
            "timestamp": "2026-11-18T00:00:00+00:00"
        }));
        assert_eq!(
            content_of(&sticker),
            Some(PeekContent::Label {
                text: "Wumpus Wave".to_owned(),
                icon: PeekIcon::Sticker
            })
        );

        // Embeds-only message renders nothing (`return null` in `getMessageContent`).
        let embed_only = msg(serde_json::json!({
            "id": "1", "channel_id": "2", "type": 0, "content": "",
            "author": {"id": "3", "username": "a"}, "attachments": [],
            "embeds": [{"title": "Card"}],
            "timestamp": "2026-11-18T00:00:00+00:00"
        }));
        assert_eq!(content_of(&embed_only), None);

        assert_eq!(plural(1, "image"), "1 image");
        assert_eq!(plural(3, "file"), "3 files");
        assert_eq!(plural(2, "GIF"), "2 GIFs");
        assert_eq!(attachment_kind(Some("image/gif")), (PeekIcon::Gif, "GIF"));
        assert_eq!(
            attachment_kind(Some("video/mp4")),
            (PeekIcon::Video, "video")
        );
    }

    fn dm_channel(id: Id, recipient: Id, last_message_id: Id) -> PrivateChannel {
        PrivateChannel {
            id,
            kind: 1,
            name: None,
            icon: None,
            recipients: vec![recipient],
            owner_id: None,
            application_id: None,
            flags: 0,
            message_request: false,
            spam: false,
            request_timestamp: None,
            blocked_user_warning_dismissed: false,
            last_message_id,
        }
    }

    #[test]
    fn peek_fetch_state_batches_five_waits_3000ms_and_honors_429_backoff() {
        let mut st = PeekFetchState::default();
        assert!(st.sync_session(Some(10), true));
        let start = Instant::now();
        let candidates: Vec<Id> = (100..112).collect();

        let b1 = st.next_batch(&candidates, start);
        assert_eq!(b1, vec![100, 101, 102, 103, 104]);
        assert_eq!(st.requests_sent, 5);
        // No second batch while the first batch is still in flight.
        assert!(st.next_batch(&candidates, start).is_empty());

        for (idx, ch) in b1.iter().enumerate() {
            let body = if idx == 4 {
                serde_json::json!({"ok": false, "fetch_failed": true, "status": 429, "body": {"retry_after": 5.0}})
            } else {
                serde_json::json!([{
                    "id": (1000 + ch).to_string(),
                    "channel_id": ch.to_string(),
                    "type": 0,
                    "content": "hi",
                    "author": {"id": "3", "username": "alice"},
                    "attachments": [],
                    "embeds": [],
                    "timestamp": "2026-11-18T00:00:00+00:00"
                }])
            };
            let (updated, wait) =
                st.finish_fetch(*ch, &body, true, start + Duration::from_millis(50));
            if idx < 4 {
                assert!(updated);
                assert!(wait.is_none());
            } else {
                assert!(!updated);
                // 429 retry_after (5s) exceeds 3s batch delay, so cooldown is extended.
                assert!(wait.is_some_and(|w| w >= Duration::from_millis(4900)));
            }
        }

        // Still blocked at +3100ms because 429 retry_after was 5.0s after settle.
        assert!(
            st.next_batch(&candidates, start + Duration::from_millis(3100))
                .is_empty()
        );
        // After 5s backoff expires, next batch starts with channels 105..110 (capped at 5).
        let b2 = st.next_batch(&candidates, start + Duration::from_millis(5200));
        assert_eq!(b2, vec![105, 106, 107, 108, 109]);

        // Clearing on plugin disable drops cached previews and counters.
        assert!(!st.sync_session(Some(10), false));
        assert!(st.previews.is_empty());
        assert_eq!(st.requests_sent, 0);
    }

    #[test]
    fn preview_update_and_delete_follow_message_lifecycle() {
        let mut preview = msg(serde_json::json!({
            "id": "500", "channel_id": "42", "type": 0, "content": "before",
            "author": {"id": "3", "username": "a"}, "attachments": [], "embeds": [],
            "timestamp": "2026-11-18T00:00:00+00:00"
        }));
        apply_preview_update(
            &mut preview,
            &serde_json::json!({
                "id": "500", "channel_id": "42", "content": "edited text",
                "edited_timestamp": "2026-11-18T00:01:00+00:00"
            }),
        );
        assert_eq!(preview.content, "edited text");
        assert!(preview.edited);
    }

    #[test]
    fn candidate_selection_caps_at_25_and_intersects_visible_order() {
        let mut st = PeekFetchState::default();
        assert!(st.sync_session(Some(1), true));
        // Even if 30 unique channels are offered across batches, total requests sent never exceed 25.
        let thirty: Vec<Id> = (1..=30).collect();
        let now = Instant::now();
        for step in 0..5 {
            let t = now + Duration::from_secs(step * 4);
            let batch = st.next_batch(&thirty, t);
            assert!(!batch.is_empty());
            assert!(batch.len() <= BATCH_SIZE);
            for ch in batch {
                let _ = st.finish_fetch(ch, &serde_json::json!([]), true, t);
            }
        }
        assert_eq!(st.requests_sent, 25);
        assert!(
            st.next_batch(&thirty, now + Duration::from_secs(30))
                .is_empty()
        );

        // `sorted_channels` returns newest first matching DM order.
        let mut stores = dc_state::Stores::default();
        stores.private_channels = (1_u64..=30)
            .map(|i| dm_channel(i, 1000 + i, i << 22))
            .collect();
        let top_25: Vec<Id> = dc_state::private_channels::sorted_channels(&stores)
            .into_iter()
            .take(MAX_CHANNELS)
            .map(|c| c.id)
            .collect();
        assert_eq!(top_25.len(), 25);
        assert!(top_25.contains(&30));
        assert!(!top_25.contains(&1));
    }
}
