//! Channel settings (module 336541 on the `standardSidebarView_jnk11m` shell): a 372px sidebar (the channel and its
//! category over Overview, Permissions, Invites, Integrations and Delete Channel) beside a 740px column with the ESC
//! button. Overview edits the name, topic, slowmode, spoiler flag and thread inactivity; any change raises
//! "Careful — you have unsaved changes!" with Reset and Save Changes (`PATCH /channels/{id}`). Measured in
//! `design/dom/settings/channel-*-darker-cozy.json`.

use super::server_settings::{
    SIDEBAR_TOTAL_WIDTH, SidebarView, close_tools, content_region, sidebar_region, solid,
};
use super::{Root, color, icon, window_controls};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use crate::parity::Parity;
use crate::ui::motion::Transitions as _;
use dc_state::permissions::MANAGE_THREADS;
use dc_state::{Channel, ChannelKind, Id};
use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, SharedString, Subscription, Window,
    deferred, div, img, prelude::*, px,
};

/// `IS_SPOILER_CHANNEL` in the channel flags (module 375389).
pub(super) const IS_SPOILER_CHANNEL: u64 = 2_097_152;
/// `s_7`: slowmode choices in seconds, up to `WA1` (six hours).
const SLOWMODE: [u64; 14] = [
    0, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 21600,
];
/// Module 268761 `Gk`: thread inactivity in minutes.
const ARCHIVE: [(u64, &str); 4] = [
    (60, "1 Hour"),
    (1440, "24 Hours"),
    (4320, "3 Days"),
    (10080, "1 Week"),
];
/// Voice/Stage bitrate choices in bps (module 336541).
const BITRATE: [u64; 8] = [8_000, 16_000, 32_000, 64_000, 96_000, 128_000, 256_000, 384_000];
/// Video quality choices (module 336541: 1 = Auto, 2 = 720p).
const VIDEO_QUALITY: [(u64, &str); 2] = [(1, "Auto"), (2, "720p")];
/// Voice/Stage user limit presets.
const USER_LIMIT: [u64; 11] = [0, 1, 2, 3, 4, 5, 10, 15, 25, 50, 99];
/// RTC region overrides (`Ms8bX+`).
const RTC_REGIONS: [(&str, &str); 13] = [
    ("", "Automatic"),
    ("brazil", "Brazil"),
    ("hongkong", "Hong Kong"),
    ("india", "India"),
    ("japan", "Japan"),
    ("rotterdam", "Rotterdam"),
    ("singapore", "Singapore"),
    ("southafrica", "South Africa"),
    ("sydney", "Sydney"),
    ("us-central", "US Central"),
    ("us-east", "US East"),
    ("us-south", "US South"),
    ("us-west", "US West"),
];
/// Forum default sort order choices.
const FORUM_SORT: [(u64, &str); 2] = [(0, "Recent Activity"), (1, "Creation Time")];
/// The Overview's illustration (`/assets/b00bbf36ff21d401.svg`), 280 by 165.
const OVERVIEW_ART: &str = "https://discordapp.com/assets/b00bbf36ff21d401.svg";
pub(super) const SAVE_KEY: &str = "channel-settings-save";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Section {
    Overview,
    Permissions,
    Invites,
    Integrations,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Select {
    Slowmode,
    Archive,
    Bitrate,
    VideoQuality,
    UserLimit,
    RtcRegion,
    ForumLayout,
    ForumSort,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Values {
    name: String,
    topic: String,
    slowmode: u64,
    spoiler: bool,
    nsfw: bool,
    archive: u64,
    bitrate: u64,
    video_quality_mode: u64,
    user_limit: u64,
    rtc_region: Option<String>,
    default_forum_layout: u64,
    default_sort_order: u64,
    /// A private thread's "Anyone can invite".
    invitable: bool,
}

/// What the account may change of the thread whose settings are open (module 406704).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ThreadRights {
    /// `H_`: MANAGE_THREADS. Slowmode and deleting need it.
    moderator: bool,
    /// `NI`: a moderator, or the owner while it is not locked.
    manage: bool,
    /// MANAGE_CHANNELS, which marking it as a spoiler needs.
    channels: bool,
    forum_post: bool,
}

pub(crate) struct ChannelSettings {
    pub channel: Id,
    pub kind: ChannelKind,
    pub section: Section,
    pub(super) name: Entity<Editor>,
    pub(super) topic: Entity<Editor>,
    slowmode: u64,
    spoiler: bool,
    nsfw: bool,
    archive: u64,
    bitrate: u64,
    video_quality_mode: u64,
    user_limit: u64,
    rtc_region: Option<String>,
    default_forum_layout: u64,
    default_sort_order: u64,
    invitable: bool,
    saved: Values,
    pub(super) open_select: Option<Select>,
    pub(super) scroll: gpui::ScrollHandle,
    pub(super) select_scroll: gpui::ScrollHandle,
    pub(super) confirm_delete: bool,
    /// Advanced permissions: the role or member shown, and overwrites changed but not saved (allow, deny, type).
    pub(super) perm_target: Option<Id>,
    pub(super) perm_edits: std::collections::HashMap<Id, (u64, u64, u64)>,
    /// "Sync permissions?" is open.
    pub(super) confirm_sync: bool,
    /// Not in the pinned client: AdvancedPermissions' simplified card was opened or folded by hand.
    pub(super) simplified_open: Option<bool>,
    /// The "+" popout's search field while it is open (`createOverwritePopout_4T6RB7`).
    pub(super) add_target: Option<(Entity<Editor>, Subscription)>,
    _events: [Subscription; 2],
}

/// Thread channel types (`PUBLIC_THREAD` / `PRIVATE_THREAD` / `ANNOUNCEMENT_THREAD`: 10..=12).
fn is_thread_kind(kind: ChannelKind) -> bool {
    matches!(kind, ChannelKind::Other(10..=12))
}

/// Only text-like channel types (`LIMITED_CHANNEL_NAME`, modules 336541 & 965805) slug names to lowercase-dashes.
pub(super) fn should_slug_channel_name(kind: ChannelKind) -> bool {
    matches!(kind, ChannelKind::Text | ChannelKind::Other(5 | 15 | 16))
}

fn rtc_region_label(region: Option<&str>) -> String {
    let code = region.unwrap_or("");
    if code.is_empty() {
        return dc_intl::t("JEmsap").to_owned();
    }
    RTC_REGIONS
        .iter()
        .find(|(k, _)| *k == code)
        .map_or_else(|| code.to_owned(), |(_, label)| dc_intl::tr(label).to_owned())
}

fn channel_settings_patch_body(
    kind: ChannelKind,
    values: &Values,
    base_flags: u64,
) -> (String, serde_json::Value) {
    let name = if should_slug_channel_name(kind) {
        super::create_channel::channel_slug(&values.name)
    } else {
        values.name.trim().to_owned()
    };
    let flags = if values.spoiler {
        base_flags | IS_SPOILER_CHANNEL
    } else {
        base_flags & !IS_SPOILER_CHANNEL
    };
    let body = match kind {
        ChannelKind::Category => serde_json::json!({ "name": name }),
        ChannelKind::Voice => serde_json::json!({
            "name": name,
            "rate_limit_per_user": values.slowmode,
            "nsfw": values.nsfw,
            "bitrate": values.bitrate,
            "video_quality_mode": values.video_quality_mode,
            "user_limit": values.user_limit,
            "rtc_region": values.rtc_region,
        }),
        ChannelKind::Other(13) => serde_json::json!({
            "name": name,
            "topic": values.topic,
            "rate_limit_per_user": values.slowmode,
            "nsfw": values.nsfw,
            "bitrate": values.bitrate,
            "video_quality_mode": values.video_quality_mode,
            "user_limit": values.user_limit,
            "rtc_region": values.rtc_region,
        }),
        ChannelKind::Other(15 | 16) => serde_json::json!({
            "name": name,
            "topic": values.topic,
            "rate_limit_per_user": values.slowmode,
            "flags": flags,
            "nsfw": values.nsfw,
            "default_auto_archive_duration": values.archive,
            "default_forum_layout": values.default_forum_layout,
            "default_sort_order": values.default_sort_order,
        }),
        _ => serde_json::json!({
            "name": name,
            "topic": values.topic,
            "rate_limit_per_user": values.slowmode,
            "flags": flags,
            "nsfw": values.nsfw,
            "default_auto_archive_duration": values.archive,
        }),
    };
    (name, body)
}

/// The body for a thread (`RT` in module 435183): what changed only, so an owner who is no moderator is not refused for
/// a field they may not set. An archived thread is opened again first (`unarchiveThreadIfNecessary`), here in one go.
fn thread_settings_patch_body(
    values: &Values,
    saved: &Values,
    base_flags: u64,
    archived: bool,
) -> (String, serde_json::Value) {
    let name = values.name.trim().to_owned();
    let mut body = serde_json::Map::new();
    if name != saved.name {
        body.insert("name".to_owned(), name.clone().into());
    }
    if values.slowmode != saved.slowmode {
        body.insert("rate_limit_per_user".to_owned(), values.slowmode.into());
    }
    if values.archive != saved.archive {
        body.insert("auto_archive_duration".to_owned(), values.archive.into());
    }
    if values.invitable != saved.invitable {
        body.insert("invitable".to_owned(), values.invitable.into());
    }
    if values.spoiler != saved.spoiler {
        body.insert("flags".to_owned(), (base_flags ^ IS_SPOILER_CHANNEL).into());
    }
    if archived {
        body.insert("archived".to_owned(), false.into());
    }
    (name, body.into())
}

/// Localized Overview name field label: `"Category Name"` (`OCAkGP`) for categories, `"Channel Name"` (`PVbHDl`) otherwise.
fn overview_name_label(kind: ChannelKind) -> &'static str {
    if kind == ChannelKind::Category {
        dc_intl::t("OCAkGP")
    } else {
        dc_intl::t("PVbHDl")
    }
}

/// Localized Overview topic field label: `"Post Guidelines"` (`yR6HwZ`) for forum/media channels, `"Channel Topic"` (`X8jMDh`) otherwise.
fn overview_topic_label(kind: ChannelKind) -> &'static str {
    if matches!(kind, ChannelKind::Other(15 | 16)) {
        dc_intl::t("yR6HwZ")
    } else {
        dc_intl::t("X8jMDh")
    }
}

/// Module 879631 `$(seconds, false)`: "Off", "N seconds", "N minutes", "N hours", "N days".
pub(super) fn slowmode_label(seconds: u64) -> String {
    let span = |count: u64, key: &str, unit: &str| {
        dc_intl::format(key, &[(unit, dc_intl::Arg::Num(count as f64))])
    };
    if seconds == 0 {
        dc_intl::t("Yl1D84").to_owned()
    } else if seconds >= 86_400 {
        span(seconds / 86_400, "k2UNz+", "days")
    } else if seconds >= 3_600 {
        span(seconds / 3_600, "xCjYxK", "hours")
    } else if seconds >= 60 {
        span(seconds / 60, "iXLF9W", "minutes")
    } else {
        span(seconds, "geSp4K", "seconds")
    }
}

impl ChannelSettings {
    pub(super) fn confirm_delete_open(&self) -> bool {
        self.confirm_delete
    }

    pub(super) fn close_delete(&mut self) {
        self.confirm_delete = false;
    }

    fn values(&self, cx: &Context<Root>) -> Values {
        Values {
            name: self.name.read(cx).text().to_owned(),
            topic: self.topic.read(cx).text().to_owned(),
            slowmode: self.slowmode,
            spoiler: self.spoiler,
            nsfw: self.nsfw,
            archive: self.archive,
            bitrate: self.bitrate,
            video_quality_mode: self.video_quality_mode,
            user_limit: self.user_limit,
            rtc_region: self.rtc_region.clone(),
            default_forum_layout: self.default_forum_layout,
            default_sort_order: self.default_sort_order,
            invitable: self.invitable,
        }
    }
}

impl Root {
    /// The channel or thread `id` with the fields its settings edit.
    fn settings_channel(&self, id: Id) -> Option<Channel> {
        let guild = self.stores.guild_of_channel(id)?;
        if let Some(known) = guild.channels.iter().find(|known| known.id == id) {
            return Some(known.clone());
        }
        let thread = guild.threads.iter().find(|known| known.id == id)?;
        let hours = thread.auto_archive_duration;
        Some(Channel {
            id,
            name: thread.name.clone(),
            kind: ChannelKind::Other(thread.kind),
            position: 0,
            parent_id: Some(thread.parent_id),
            last_message_id: thread.last_message_id,
            overwrites: Vec::new(),
            user_limit: 0,
            bitrate: 0,
            video_quality_mode: 0,
            topic: None,
            rate_limit_per_user: thread.rate_limit_per_user,
            flags: thread.flags,
            nsfw: false,
            default_auto_archive_duration: (hours > 0).then_some(hours),
            application_id: None,
            extras: Default::default(),
        })
    }

    /// `None` for a channel.
    fn thread_rights(&self, id: Id) -> Option<ThreadRights> {
        let guild = self.stores.guild_of_channel(id)?;
        let thread = guild.threads.iter().find(|known| known.id == id)?;
        let parent = guild.channels.iter().find(|known| known.id == thread.parent_id);
        let can = |bit| parent.is_some_and(|parent| self.can_in_channel(parent, bit));
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        let moderator = can(MANAGE_THREADS);
        Some(ThreadRights {
            moderator,
            manage: moderator || (!thread.locked && me.is_some() && thread.owner_id == me),
            channels: can(dc_state::permissions::MANAGE_CHANNELS),
            forum_post: parent.is_some_and(Channel::is_forum),
        })
    }

    pub(super) fn channel_settings_dirty(&self, cx: &Context<Self>) -> bool {
        self.channel_settings
            .as_ref()
            .is_some_and(|open| open.values(cx) != open.saved || !open.perm_edits.is_empty())
    }

    pub(super) fn open_channel_settings(
        &mut self,
        channel: Id,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(known) = self.settings_channel(channel) else {
            return;
        };
        let invitable = self
            .stores
            .guild_of_channel(channel)
            .and_then(|guild| guild.threads.iter().find(|known| known.id == channel))
            .is_none_or(|thread| thread.invitable);
        let saved = Values {
            name: known.name.clone(),
            topic: known.topic.clone().unwrap_or_default(),
            slowmode: known.rate_limit_per_user,
            spoiler: known.flags & IS_SPOILER_CHANNEL != 0,
            nsfw: known.nsfw,
            archive: known.default_auto_archive_duration.unwrap_or(4320),
            bitrate: known.bitrate,
            video_quality_mode: known.video_quality_mode,
            user_limit: known.user_limit,
            rtc_region: known.rtc_region.clone(),
            default_forum_layout: known.default_forum_layout,
            default_sort_order: known.default_sort_order.unwrap_or(0),
            invitable,
        };
        let name = cx.new(|cx| {
            let mut editor = Editor::new(super::editor_style(), cx);
            editor.set_scrolling_single_line();
            editor.set_text(&saved.name);
            editor
        });
        let topic = cx.new(|cx| {
            let mut editor = Editor::new(super::editor_style(), cx);
            editor.set_placeholder_message("Let everyone know how to use this channel!");
            editor.set_text(&saved.topic);
            editor
        });
        let slug_live = should_slug_channel_name(known.kind);
        let name_events = cx.subscribe(&name, move |this, editor, event: &EditorEvent, cx| {
            match event {
                // Text-like channel names are slugged as they are typed: lower case, dashes for spaces.
                EditorEvent::Edited if slug_live => {
                    let text = editor.read(cx).text().to_owned();
                    let slug = super::create_channel::channel_slug_live(&text);
                    if slug != text {
                        editor.update(cx, |editor, _| editor.set_text(&slug));
                    }
                }
                EditorEvent::Submit(text) => {
                    let text = text.clone();
                    editor.update(cx, |editor, _| editor.set_text(&text));
                }
                EditorEvent::Cancel => {
                    if !this.channel_settings_dirty(cx) {
                        this.channel_settings = None;
                    }
                }
                EditorEvent::Edited => {}
            }
            cx.notify();
        });
        let topic_events = cx.subscribe(&topic, |this, editor, event: &EditorEvent, cx| {
            match event {
                EditorEvent::Submit(text) => {
                    let text = text.clone();
                    editor.update(cx, |editor, _| editor.set_text(&text));
                }
                EditorEvent::Cancel => {
                    if !this.channel_settings_dirty(cx) {
                        this.channel_settings = None;
                    }
                }
                EditorEvent::Edited => {}
            }
            cx.notify();
        });
        self.channel_settings = Some(ChannelSettings {
            channel,
            kind: known.kind,
            section: Section::Overview,
            name,
            topic,
            slowmode: saved.slowmode,
            spoiler: saved.spoiler,
            nsfw: saved.nsfw,
            archive: saved.archive,
            bitrate: saved.bitrate,
            video_quality_mode: saved.video_quality_mode,
            user_limit: saved.user_limit,
            rtc_region: saved.rtc_region.clone(),
            default_forum_layout: saved.default_forum_layout,
            default_sort_order: saved.default_sort_order,
            invitable: saved.invitable,
            saved,
            open_select: None,
            scroll: gpui::ScrollHandle::new(),
            select_scroll: gpui::ScrollHandle::new(),
            confirm_delete: false,
            perm_target: None,
            perm_edits: std::collections::HashMap::new(),
            confirm_sync: false,
            simplified_open: None,
            add_target: None,
            _events: [name_events, topic_events],
        });
        self.request_image(OVERVIEW_ART.to_owned(), OVERVIEW_ART.to_owned());
        let plus = super::channel_settings_pages::ADD_TARGET_ART;
        self.request_image(plus.to_owned(), plus.to_owned());
        let _ = window;
        cx.notify();
    }

    fn reset_channel_settings(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.channel_settings.as_mut() else {
            return;
        };
        let saved = open.saved.clone();
        open.name
            .update(cx, |editor, _| editor.set_text(&saved.name));
        open.topic
            .update(cx, |editor, _| editor.set_text(&saved.topic));
        open.slowmode = saved.slowmode;
        open.spoiler = saved.spoiler;
        open.nsfw = saved.nsfw;
        open.archive = saved.archive;
        open.bitrate = saved.bitrate;
        open.video_quality_mode = saved.video_quality_mode;
        open.user_limit = saved.user_limit;
        open.rtc_region = saved.rtc_region.clone();
        open.default_forum_layout = saved.default_forum_layout;
        open.default_sort_order = saved.default_sort_order;
        open.invitable = saved.invitable;
        open.perm_edits.clear();
        cx.notify();
    }

    /// `updateChannel`: the edited fields in one PATCH; the flags keep every other bit.
    fn save_channel_settings(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.channel_settings.as_ref() else {
            return;
        };
        let values = open.values(cx);
        let channel = open.channel;
        let kind = open.kind;
        // Advanced permissions: one PUT per changed overwrite.
        for (target, (allow, deny, overwrite_kind)) in &open.perm_edits {
            let _ = self.requests.send(Request::Rest {
                key: None,
                method: reqwest::Method::PUT,
                route: format!("/channels/{channel}/permissions/{target}"),
                body: Some(serde_json::json!({
                    "id": target.to_string(),
                    "type": overwrite_kind,
                    "allow": allow.to_string(),
                    "deny": deny.to_string(),
                })),
            });
        }
        let overview_dirty = values != open.saved;
        let base_flags = self.settings_channel(channel).map_or(0, |known| known.flags);
        let archived = self
            .stores
            .guild_of_channel(channel)
            .and_then(|guild| guild.threads.iter().find(|known| known.id == channel))
            .is_some_and(|thread| thread.archived);
        let of_thread = is_thread_kind(kind)
            .then(|| thread_settings_patch_body(&values, &open.saved, base_flags, archived));
        if of_thread.as_ref().is_some_and(|(name, _)| name.is_empty()) {
            // `uXA573`: a thread needs a name; the change stays unsaved.
            return;
        }
        if let Some(open) = self.channel_settings.as_mut() {
            open.perm_edits.clear();
        }
        if !overview_dirty {
            cx.notify();
            return;
        }
        let (name, body) =
            of_thread.unwrap_or_else(|| channel_settings_patch_body(kind, &values, base_flags));
        let _ = self.requests.send(Request::Rest {
            key: Some(SAVE_KEY.to_owned()),
            method: reqwest::Method::PATCH,
            route: format!("/channels/{channel}"),
            body: Some(body),
        });
        if let Some(open) = self.channel_settings.as_mut() {
            open.saved = Values { name, ..values };
        }
        cx.notify();
    }

    /// The PATCH answered: the channel as the server keeps it.
    pub(super) fn channel_settings_saved(
        &mut self,
        report: &serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        if report["ok"] == true {
            // A thread's change comes by THREAD_UPDATE; the answer lacks the account's own membership.
            if !report["body"]["type"].as_u64().is_some_and(|kind| (10..=12).contains(&kind)) {
                self.stores.dispatch("CHANNEL_UPDATE", &report["body"]);
            }
            if let Some(open) = self.channel_settings.as_mut()
                && let Some(name) = report["body"]["name"].as_str()
            {
                let name = name.to_owned();
                open.saved.name = name.clone();
                open.name.update(cx, |editor, _| editor.set_text(&name));
            }
        }
        cx.notify();
    }

    pub(super) fn sidebar_item(
        &self,
        id: &'static str,
        label: &'static str,
        selected: bool,
        danger: bool,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Root, &mut Context<Root>) + 'static,
    ) -> AnyElement {
        let line_h = self.ui_density().side_tab_line_height();
        div()
            .id(id)
            .h(px(line_h + 12.))
            .mb(px(2.))
            .px(px(10.))
            .rounded(px(4.))
            .cursor_pointer()
            .flex()
            .items_center()
            .text_size(px(16.))
            .line_height(px(line_h))
            .font_weight(FontWeight(500.))
            .text_color(if danger {
                color("--text-feedback-critical")
            } else if selected {
                color("--text-strong")
            } else {
                color("--text-subtle")
            })
            .when(selected, |this| this.bg(color("--background-mod-strong")))
            .when(!selected, |this| {
                this.hover(|style| style.bg(color("--background-mod-subtle")))
            })
            .child(div().min_w_0().flex_1().child(label))
            .when(danger, |this| {
                this.child(icon(
                    "channel_settings_trash",
                    16.,
                    "--text-feedback-critical",
                ))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                run(this, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn field_label(text: &'static str) -> gpui::Div {
        div()
            .mb(px(8.))
            .h(px(20.))
            .text_size(px(16.))
            .line_height(px(20.))
            .font_weight(FontWeight(500.))
            .text_color(color("--text-strong"))
            .child(text)
    }

    fn helper(text: &'static str) -> gpui::Div {
        div()
            .mt(px(4.))
            .pr(px(12.))
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(color("--text-subtle"))
            .child(text)
    }

    fn select_key(which: Select) -> &'static str {
        match which {
            Select::Slowmode => "channel-settings-slowmode",
            Select::Archive => "channel-settings-archive",
            Select::Bitrate => "channel-settings-bitrate",
            Select::VideoQuality => "channel-settings-video-quality",
            Select::UserLimit => "channel-settings-user-limit",
            Select::RtcRegion => "channel-settings-rtc-region",
            Select::ForumLayout => "channel-settings-forum-layout",
            Select::ForumSort => "channel-settings-forum-sort",
        }
    }

    /// `selectField_vWC4bk`: the chosen label and the chevron; a click opens the list.
    fn select_field(
        &self,
        which: Select,
        label: String,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = Self::select_key(which);
        div()
            .id(key)
            .relative()
            .child(self.anchor_probe(key))
            .h(px(40.))
            .rounded(px(8.))
            .border_1()
            .border_color(if open {
                color("--input-border-active")
            } else {
                color("--input-border-default")
            })
            .rule(crate::ui::motion::Rule::TextField)
            .bg(color("--input-background-default"))
            .cursor_pointer()
            .flex()
            .items_center()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .flex_1()
                    .pl(px(12.))
                    .text_size(px(16.))
                    .text_color(color("--text-default"))
                    .child(label),
            )
            .child(
                div().flex_none().w(px(36.)).pr(px(4.)).flex().justify_center().child(
                    gpui::svg()
                        .path("icons/combo_chevron.svg")
                        .size(px(20.))
                        .text_color(color("--text-strong"))
                        .with_transformation(crate::ui::motion::flip(
                            crate::ui::motion::key(key),
                            open,
                            crate::ui::motion::css(200., crate::ui::motion::Ease::EaseOut)
                                .full_motion(),
                        )),
                ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(settings) = this.channel_settings.as_mut() {
                    settings.open_select = if settings.open_select == Some(which) {
                        None
                    } else {
                        settings
                            .select_scroll
                            .set_offset(gpui::point(px(0.), px(0.)));
                        Some(which)
                    };
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn overview(
        &self,
        open: &ChannelSettings,
        channel: &dc_state::Channel,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = open.kind;
        let is_category = kind == ChannelKind::Category;
        let is_voice = kind == ChannelKind::Voice;
        let is_stage = kind == ChannelKind::Other(13);
        let is_forum = matches!(kind, ChannelKind::Other(15 | 16));
        let thread = self.thread_rights(open.channel);
        let has_topic = !is_category && !is_voice && thread.is_none();
        let has_slowmode = !is_category;
        let has_visibility = !is_category && thread.is_none();
        let has_spoiler = !is_category && !is_voice && !is_stage;
        let has_archive = !is_category && !is_voice && !is_stage;
        // What the account may not change stays in sight, dimmed.
        let held = |field: gpui::Div, held: bool| {
            field.when(held, |field| {
                field
                    .relative()
                    .opacity(0.5)
                    .child(div().absolute().inset_0().occlude())
            })
        };
        let topic_length = open.topic.read(cx).text().chars().count();
        let topic_ed = open.topic.clone();
        let name_ed = open.name.clone();
        let toolbar_button = |id: &'static str, glyph: &'static str, wrap: &'static str| {
            let ed = topic_ed.clone();
            div()
                .id(id)
                .size(px(32.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(color("--background-mod-subtle")))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(glyph, 20., "--icon-subtle"))
                .on_click(move |_, window, cx| {
                    let wrapped = {
                        let text = ed.read(cx);
                        let sel = text.selected_text();
                        if sel.is_empty() {
                            format!("{wrap}{wrap}")
                        } else {
                            format!("{wrap}{sel}{wrap}")
                        }
                    };
                    let handle = gpui::Focusable::focus_handle(ed.read(cx), cx);
                    window.focus(&handle, cx);
                    ed.update(cx, |editor, cx| editor.insert(&wrapped, cx));
                })
        };
        let emoji_button = |id: &'static str, editor: Entity<Editor>, size: f32| {
            self.images.get("emoji_button").cloned().map(|picture| {
                div()
                    .id(id)
                    .size(px(26.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(color("--background-mod-subtle")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        let at = event.position();
                        this.picker_field = Some(editor.clone());
                        this.open_picker(
                            super::picker::Target::Field,
                            gpui::point(at.x, at.y - px(24.)),
                            window,
                            cx,
                        );
                    }))
                    .child(img(picture).size(px(size)).grayscale(true))
            })
        };
        let name_field = div()
            .flex()
            .flex_col()
            .child(Self::field_label(match thread {
                Some(rights) if rights.forum_post => dc_intl::t("uyVrTN"),
                Some(_) => dc_intl::t("j3XWjD"),
                None => overview_name_label(kind),
            }))
            .child(
                div()
                    .id("channel-settings-name-box")
                    .cursor_text()
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(settings) = this.channel_settings.as_ref() {
                            let handle = gpui::Focusable::focus_handle(settings.name.read(cx), cx);
                            window.focus(&handle, cx);
                        }
                    }))
                    .h(px(40.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(color("--input-border-default"))
                    .bg(color("--input-background-default"))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .pl(px(12.))
                            .child(open.name.clone()),
                    )
                    .child(
                        div()
                            .pr(px(8.))
                            .children(emoji_button("channel-settings-name-emoji", name_ed, 18.)),
                    ),
            );
        let topic_emoji_ed = open.topic.clone();
        let topic_field = has_topic.then(|| {
            div()
                .flex()
                .flex_col()
                .child(Self::field_label(overview_topic_label(kind)))
                .child(
                    // `staticToolbar_hPmUPu` keeps -4px under it, which the control's 4px gap cancels.
                    div()
                        .h(px(32.))
                        .rounded_t(px(4.))
                        .bg(gpui::rgba(0x97979f29))
                        .flex()
                        .items_center()
                        .child(toolbar_button("topic-bold", "topic_bold", "**"))
                        .child(toolbar_button("topic-italic", "topic_italic", "*"))
                        .child(toolbar_button("topic-underline", "topic_underline", "__"))
                        .child(toolbar_button("topic-strike", "topic_strike", "~~"))
                        .child(
                            div()
                                .mx(px(6.))
                                .w(px(1.))
                                .h(px(20.))
                                .bg(color("--border-subtle")),
                        )
                        .child(toolbar_button("topic-spoiler", "topic_spoiler", "||"))
                        .child(div().flex_1())
                        .child(div().pr(px(6.)).children(emoji_button(
                            "channel-settings-topic-emoji",
                            topic_emoji_ed,
                            18.,
                        ))),
                )
                .child(
                    div()
                        .id("channel-settings-topic-box")
                        .cursor_text()
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(settings) = this.channel_settings.as_ref() {
                                let handle =
                                    gpui::Focusable::focus_handle(settings.topic.read(cx), cx);
                                window.focus(&handle, cx);
                            }
                        }))
                        .relative()
                        .min_h(px(202.))
                        .rounded_b(px(8.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--input-background-default"))
                        .child(
                            div()
                                .pl(px(15.))
                                .pr(px(12.))
                                .pt(px(17.))
                                .pb(px(26.))
                                .child(open.topic.clone()),
                        )
                        .child(
                            div()
                                .absolute()
                                .right(px(15.))
                                .bottom(px(4.))
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(600.))
                                .text_color(color("--text-default"))
                                .child(1024usize.saturating_sub(topic_length).to_string()),
                        ),
                )
        });
        let slowmode = has_slowmode.then(|| {
            held(div(), thread.is_some_and(|rights| !rights.moderator))
                .mb(px(8.))
                .flex()
                .flex_col()
                .child(Self::field_label(dc_intl::tr("Slowmode")))
                .child(self.select_field(
                    Select::Slowmode,
                    slowmode_label(open.slowmode),
                    open.open_select == Some(Select::Slowmode),
                    cx,
                ))
                .child(Self::helper(if thread.is_some() {
                    dc_intl::t("OMmNCv")
                } else {
                    dc_intl::tr("Members will be restricted to sending one message and creating one thread per this interval, unless they have the Bypass Slowmode permission.")
                }))
        });
        let radio = |id: &'static str,
                     title: &'static str,
                     detail: &'static str,
                     chosen: bool,
                     spoiler: bool,
                     nsfw: bool| {
            div()
                .id(id)
                .relative()
                .pl(px(32.))
                .cursor_pointer()
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .child(super::settings::radio_dot(chosen)),
                )
                .child(
                    div()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .text_color(color("--text-default"))
                        .child(title),
                )
                .child(
                    div()
                        .mt(px(4.))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-subtle"))
                        .child(detail),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(settings) = this.channel_settings.as_mut() {
                        settings.spoiler = spoiler;
                        settings.nsfw = nsfw;
                    }
                    cx.notify();
                }))
        };
        let visibility = has_visibility.then(|| {
            div()
                .py(px(8.))
                .flex()
                .flex_col()
                .child(Self::field_label(dc_intl::tr("Content Visibility")))
                .child(
                    div()
                        .pt(px(8.))
                        .pb(px(4.))
                        .flex()
                        .flex_col()
                        .gap(px(16.))
                        .child(radio(
                            "channel-settings-visibility-default",
                            dc_intl::t("OtnNJE"),
                            dc_intl::tr("Channel content is always visible."),
                            !open.spoiler && !open.nsfw,
                            false,
                            false,
                        ))
                        .when(has_spoiler, |list| {
                            list.child(radio(
                                "channel-settings-visibility-spoiler",
                                dc_intl::tr("Spoiler Channel"),
                                dc_intl::tr("Mark this channel as containing spoilers, so that plot twists, heavy topics, or other sensitive discussions are hidden until users choose to view."),
                                open.spoiler && !open.nsfw,
                                true,
                                false,
                            ))
                        })
                        .child(radio(
                            "channel-settings-visibility-nsfw",
                            dc_intl::t("Es25Yf"),
                            dc_intl::t("9eUgwR"),
                            open.nsfw,
                            false,
                            true,
                        )),
                )
        });
        let archive_label = ARCHIVE
            .iter()
            .find(|(minutes, _)| *minutes == open.archive)
            .map_or_else(|| dc_intl::tr("3 Days").to_owned(), |(_, label)| dc_intl::tr(label).to_owned());
        let archive = has_archive.then(|| {
            held(div(), thread.is_some_and(|rights| !rights.manage))
                .when(thread.is_none(), |field| field.mt(px(16.)))
                .flex()
                .flex_col()
                .child(Self::field_label(dc_intl::tr("Hide After Inactivity")))
                .child(self.select_field(
                    Select::Archive,
                    archive_label,
                    open.open_select == Some(Select::Archive),
                    cx,
                ))
                .child(Self::helper(match thread {
                    Some(rights) if rights.forum_post => dc_intl::t("3aJN9M"),
                    Some(_) => dc_intl::t("YUXr4Z"),
                    None => {
                        dc_intl::tr("New threads will not show in the channel list after being inactive for the specified duration.")
                    }
                }))
        });
        // `e9.d`: the label over its description, the switch at the right.
        let switch = |id: &'static str,
                      title: &'static str,
                      detail: &'static str,
                      on: bool,
                      set: fn(&mut ChannelSettings)| {
            div()
                .id(id)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(16.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-strong"))
                                .child(title),
                        )
                        .child(
                            div()
                                .mt(px(4.))
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .text_color(color("--text-subtle"))
                                .child(detail),
                        ),
                )
                .child(super::create_channel::switch(on))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(settings) = this.channel_settings.as_mut() {
                        set(settings);
                    }
                    cx.notify();
                }))
        };
        let invitable = thread.filter(|_| kind == ChannelKind::Other(12)).map(|rights| {
            held(div(), !rights.manage).child(switch(
                "channel-settings-invitable",
                dc_intl::t("s2rpNf"),
                dc_intl::t("cSyXJk"),
                open.invitable,
                |settings| settings.invitable = !settings.invitable,
            ))
        });
        let thread_spoiler = thread.map(|rights| {
            held(div(), !rights.channels).child(switch(
                "channel-settings-thread-spoiler",
                dc_intl::t("TvUHTb"),
                dc_intl::t("ddWXHa"),
                open.spoiler,
                |settings| settings.spoiler = !settings.spoiler,
            ))
        });
        let voice_controls = (is_voice || is_stage).then(|| {
            let bitrate_label = format!("{} kbps", open.bitrate / 1000);
            let quality_label = VIDEO_QUALITY
                .iter()
                .find(|(mode, _)| *mode == open.video_quality_mode)
                .map_or_else(|| dc_intl::t("jjKYpu").to_owned(), |(_, label)| dc_intl::tr(label).to_owned());
            let limit_label = if open.user_limit == 0 {
                dc_intl::tr("No Limit").to_owned()
            } else {
                dc_intl::format("3uHFUR", &[("num", dc_intl::Arg::Num(open.user_limit as f64))])
            };
            let region_label = rtc_region_label(open.rtc_region.as_deref());
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(Self::field_label(dc_intl::t("w2d0vU")))
                        .child(self.select_field(
                            Select::Bitrate,
                            bitrate_label,
                            open.open_select == Some(Select::Bitrate),
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(Self::field_label(dc_intl::t("jhJEJs")))
                        .child(self.select_field(
                            Select::VideoQuality,
                            quality_label,
                            open.open_select == Some(Select::VideoQuality),
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(Self::field_label(dc_intl::t("/AoSGN")))
                        .child(self.select_field(
                            Select::UserLimit,
                            limit_label,
                            open.open_select == Some(Select::UserLimit),
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(Self::field_label(dc_intl::t("Ms8bX+")))
                        .child(self.select_field(
                            Select::RtcRegion,
                            region_label,
                            open.open_select == Some(Select::RtcRegion),
                            cx,
                        )),
                )
        });
        let channel_id = open.channel;
        let forum_controls = is_forum.then(|| {
            let layout_label = if open.default_forum_layout == 2 {
                dc_intl::tr("Gallery View").to_owned()
            } else {
                dc_intl::t("4HXEZG").to_owned()
            };
            let sort_label = FORUM_SORT
                .iter()
                .find(|(v, _)| *v == open.default_sort_order)
                .map_or_else(|| dc_intl::t("ElZtzj").to_owned(), |(_, l)| dc_intl::tr(l).to_owned());
            let tag_pills: Vec<AnyElement> = channel
                .available_tags
                .iter()
                .map(|tag| {
                    let tag_id = tag.id.to_string();
                    let tag_name = tag.name.clone();
                    let tag_emoji_id = tag.emoji_id.map(|id| id.to_string());
                    let tag_emoji = tag.emoji_name.clone();
                    let moderated = tag.moderated;
                    let pill_label = match &tag.emoji_name {
                        Some(em) if !em.is_empty() => format!("{em} {}", tag.name),
                        _ => tag.name.clone(),
                    };
                    div()
                        .id(SharedString::from(format!("channel-forum-tag-{}", tag.id)))
                        .h(px(28.))
                        .px(px(10.))
                        .rounded_full()
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--background-mod-subtle"))
                        .cursor_pointer()
                        .hover(|s| s.bg(color("--background-mod-normal")))
                        .flex()
                        .items_center()
                        .text_size(px(13.))
                        .font_weight(FontWeight(500.))
                        .text_color(color("--text-strong"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_forum_tag_editor(
                                channel_id,
                                Some(tag_id.clone()),
                                tag_name.clone(),
                                tag_emoji_id.clone(),
                                tag_emoji.clone(),
                                moderated,
                                cx,
                            );
                        }))
                        .child(pill_label)
                        .into_any_element()
                })
                .collect();
            div()
                .flex()
                .flex_col()
                .gap(px(24.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(Self::field_label(dc_intl::t("kQvoC/")))
                        .child(self.select_field(
                            Select::ForumLayout,
                            layout_label,
                            open.open_select == Some(Select::ForumLayout),
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(Self::field_label(dc_intl::tr("Default Sort Order")))
                        .child(self.select_field(
                            Select::ForumSort,
                            sort_label,
                            open.open_select == Some(Select::ForumSort),
                            cx,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(Self::field_label(dc_intl::tr("Tags")))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(8.))
                                .children(tag_pills)
                                .child(
                                    div()
                                        .id("channel-forum-create-tag")
                                        .h(px(28.))
                                        .px(px(12.))
                                        .rounded(px(6.))
                                        .bg(color("--control-primary-background-default"))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight(600.))
                                        .text_color(color("--control-primary-text-default"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_forum_tag_editor(
                                                channel_id,
                                                None,
                                                String::new(),
                                                None,
                                                None,
                                                false,
                                                cx,
                                            );
                                        }))
                                        .child(dc_intl::tr("Create Tag")),
                                )
                                .child(
                                    div()
                                        .id("channel-forum-default-reaction")
                                        .h(px(28.))
                                        .px(px(12.))
                                        .rounded(px(6.))
                                        .border_1()
                                        .border_color(color("--control-secondary-border-default"))
                                        .bg(color("--control-secondary-background-default"))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(13.))
                                        .font_weight(FontWeight(500.))
                                        .text_color(color("--control-secondary-text-default"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_forum_default_reaction(channel_id, cx);
                                        }))
                                        .child(dc_intl::tr("Default Reaction")),
                                ),
                        ),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                div()
                    .h(px(24.))
                    .text_size(px(20.))
                    .line_height(px(24.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--text-strong"))
                    .child(dc_intl::t("/dp6yY")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(24.))
                    .child(name_field)
                    .children(topic_field)
                    .children(slowmode)
                    .children(visibility)
                    .children(voice_controls)
                    .children(forum_controls)
                    .children(archive)
                    .children(invitable)
                    .children(thread_spoiler),
            )
            .child(
                div().mt(px(60.)).flex().justify_center().children(
                    self.images
                        .get(OVERVIEW_ART)
                        .cloned()
                        .map(|art| img(art).w(px(280.)).h(px(165.))),
                ),
            )
            .into_any_element()
    }

    /// The open select's list (`selectDropdown_vWC4bk`): 40px rows, the choice checked, above the field when it does
    /// not fit below, 4px off it.
    pub(super) fn channel_settings_select(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.channel_settings.as_ref()?;
        let which = open.open_select?;
        let key = Self::select_key(which);
        let field = self.tip_anchors.borrow().get(key).copied()?;
        let options: Vec<(Option<String>, u64, String, bool)> = match which {
            Select::Slowmode => SLOWMODE
                .iter()
                .map(|seconds| (None, *seconds, slowmode_label(*seconds), *seconds == open.slowmode))
                .collect(),
            Select::Archive => ARCHIVE
                .iter()
                .map(|(minutes, label)| (None, *minutes, dc_intl::tr(label).to_owned(), *minutes == open.archive))
                .collect(),
            Select::Bitrate => BITRATE
                .iter()
                .map(|bps| (None, *bps, format!("{} kbps", bps / 1000), *bps == open.bitrate))
                .collect(),
            Select::VideoQuality => VIDEO_QUALITY
                .iter()
                .map(|(mode, label)| (None, *mode, dc_intl::tr(label).to_owned(), *mode == open.video_quality_mode))
                .collect(),
            Select::UserLimit => USER_LIMIT
                .iter()
                .map(|lim| {
                    let lbl = if *lim == 0 {
                        dc_intl::tr("No Limit").to_owned()
                    } else {
                        dc_intl::format("3uHFUR", &[("num", dc_intl::Arg::Num(*lim as f64))])
                    };
                    (None, *lim, lbl, *lim == open.user_limit)
                })
                .collect(),
            Select::RtcRegion => {
                let current_code = open.rtc_region.as_deref().unwrap_or("");
                RTC_REGIONS
                    .iter()
                    .map(|(code, label)| {
                        (
                            Some((*code).to_owned()),
                            0,
                            dc_intl::tr(label).to_owned(),
                            *code == current_code,
                        )
                    })
                    .collect()
            }
            Select::ForumLayout => [
                (1u64, dc_intl::t("4HXEZG")),
                (2u64, dc_intl::tr("Gallery View")),
            ]
            .into_iter()
            .map(|(v, label)| {
                let chosen = (open.default_forum_layout == 0 && v == 1) || open.default_forum_layout == v;
                (None, v, label.to_owned(), chosen)
            })
            .collect(),
            Select::ForumSort => FORUM_SORT
                .iter()
                .map(|(v, label)| (None, *v, dc_intl::tr(label).to_owned(), *v == open.default_sort_order))
                .collect(),
        };
        let height = (options.len() as f32 * 40. + 8.).min(208.) + 2.;
        let below =
            f32::from(field.bottom()) + 4. + height <= f32::from(window.viewport_size().height);
        let top = if below {
            f32::from(field.bottom()) + 4.
        } else {
            f32::from(field.top()) - 4. - height
        };
        let rows = options.into_iter().enumerate().map(|(ix, (str_val, num_val, label, chosen))| {
            div()
                .id(SharedString::from(format!("{key}-{ix}")))
                .flex_none()
                .h(px(40.))
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .flex()
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .flex_1()
                        .pl(px(8.))
                        .text_size(px(16.))
                        .text_color(color("--text-strong"))
                        .child(label),
                )
                .when(chosen, |this| {
                    this.child(
                        div()
                            .px(px(4.))
                            .child(icon("select_check", 20., "--text-strong")),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(settings) = this.channel_settings.as_mut() {
                        match which {
                            Select::Slowmode => settings.slowmode = num_val,
                            Select::Archive => settings.archive = num_val,
                            Select::Bitrate => settings.bitrate = num_val,
                            Select::VideoQuality => settings.video_quality_mode = num_val,
                            Select::UserLimit => settings.user_limit = num_val,
                            Select::RtcRegion => {
                                settings.rtc_region = str_val.clone().filter(|s| !s.is_empty());
                            }
                            Select::ForumLayout => settings.default_forum_layout = num_val,
                            Select::ForumSort => settings.default_sort_order = num_val,
                        }
                        settings.open_select = None;
                    }
                    cx.notify();
                }))
        });
        Some(
            deferred(
                div()
                    .id("channel-settings-select")
                    .occlude()
                    .absolute()
                    .left(field.left())
                    .top(px(top))
                    .w(field.size.width)
                    .h(px(height))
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
                    .on_mouse_down_out(cx.listener(
                        move |this, event: &gpui::MouseDownEvent, _, cx| {
                            if !field.contains(&event.position)
                                && let Some(settings) = this.channel_settings.as_mut()
                            {
                                settings.open_select = None;
                                cx.notify();
                            }
                        },
                    ))
                    .child(
                        // `listBox_b5PEJH` (`475825.Ei`, `auto_tqapBM`): a 16px gutter beside the rows for the scrollbar.
                        div()
                            .relative()
                            .size_full()
                            .child(
                                div()
                                    .id("channel-settings-select-list")
                                    .size_full()
                                    .p(px(4.))
                                    .pr(px(20.))
                                    .overflow_y_scroll()
                                    .track_scroll(&open.select_scroll)
                                    .flex()
                                    .flex_col()
                                    .children(rows),
                            )
                            .child(super::scrollbar::auto_vertical(open.select_scroll.clone())),
                    ),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    pub(super) fn channel_settings_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.channel_settings.as_ref()?;
        let channel_id = open.channel;
        let guild = self.stores.guild_of_channel(channel_id)?;
        let channel = self.settings_channel(channel_id)?;
        let category = channel
            .parent_id
            .and_then(|parent| guild.channels.iter().find(|known| known.id == parent))
            .map(|parent| parent.name.clone());
        let dirty = open.values(cx) != open.saved || !open.perm_edits.is_empty();
        let section = open.section;
        let header = div()
            .h(px(24.))
            .px(px(10.))
            .pb(px(6.))
            .flex()
            .items_center()
            .gap(px(2.))
            .child(icon(
                if matches!(channel.kind, ChannelKind::Voice | ChannelKind::Other(13)) {
                    "voice_channel"
                } else {
                    "text_channel"
                },
                12.,
                "--channels-default",
            ))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--channels-default"))
                    .child(open.name.read(cx).text().to_owned()),
            )
            .children(category.map(|category| {
                div()
                    .ml(px(4.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-default"))
                    .child(category)
            }));
        let go = |section: Section| {
            move |this: &mut Root, cx: &mut Context<Root>| {
                if this
                    .channel_settings
                    .as_ref()
                    .is_some_and(|s| s.section != section)
                    && this.channel_settings_dirty(cx)
                {
                    return;
                }
                if let Some(settings) = this.channel_settings.as_mut() {
                    settings.section = section;
                    settings.open_select = None;
                    let channel = settings.channel;
                    match section {
                        Section::Invites => this.request_channel_settings_page(channel, true),
                        Section::Integrations => this.request_channel_settings_page(channel, false),
                        Section::Overview | Section::Permissions => {}
                    }
                }
            }
        };
        let is_category = channel.kind == ChannelKind::Category;
        let thread = self.thread_rights(channel_id);
        let is_thread = thread.is_some();
        let webhook_capable = matches!(
            channel.kind,
            ChannelKind::Text | ChannelKind::Voice | ChannelKind::Other(5 | 15 | 16)
        );
        let can_manage_roles = self.can_in_channel(&channel, dc_state::permissions::MANAGE_ROLES);
        let can_manage_channels =
            self.can_in_channel(&channel, dc_state::permissions::MANAGE_CHANNELS);
        let can_manage_webhooks =
            self.can_in_channel(&channel, dc_state::permissions::MANAGE_WEBHOOKS);
        let show_permissions = can_manage_roles && !is_thread;
        let show_invites = !is_category && !is_thread && can_manage_channels;
        let show_integrations = webhook_capable && (can_manage_webhooks || can_manage_channels);
        let delete_label = if is_category {
            dc_intl::t("ifbXnL")
        } else if thread.is_some_and(|rights| rights.forum_post) {
            dc_intl::t("nEOg1N")
        } else if is_thread {
            dc_intl::t("H7vTe2")
        } else {
            dc_intl::t("8D8Rsb")
        };
        let view = SidebarView::of(self.viewport.0);
        let sidebar = sidebar_region(view)
            .bg(solid("--background-base-lowest"))
            .pr(px(8.))
            .flex()
            .justify_end()
            .child(
                div()
                    .when(view.narrow, |this| this.w_full())
                    .when(!view.narrow, |this| this.w(px(SIDEBAR_TOTAL_WIDTH)))
                    .pt(px(60.))
                    .pl(px(20.))
                    .pr(px(6.))
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(self.sidebar_item(
                        "channel-settings-overview",
                        dc_intl::t("/dp6yY"),
                        section == Section::Overview,
                        false,
                        cx,
                        go(Section::Overview),
                    ))
                    .when(show_permissions, |nav| {
                        nav.child(self.sidebar_item(
                            "channel-settings-permissions",
                            dc_intl::t("xrmhRX"),
                            section == Section::Permissions,
                            false,
                            cx,
                            go(Section::Permissions),
                        ))
                    })
                    .when(show_invites, |nav| {
                        nav.child(self.sidebar_item(
                            "channel-settings-invites",
                            dc_intl::t("9F90ic"),
                            section == Section::Invites,
                            false,
                            cx,
                            go(Section::Invites),
                        ))
                    })
                    .when(show_integrations, |nav| {
                        nav.child(self.sidebar_item(
                            "channel-settings-integrations",
                            dc_intl::t("s69NLF"),
                            section == Section::Integrations,
                            false,
                            cx,
                            go(Section::Integrations),
                        ))
                    })
                    .when(thread.map_or(can_manage_channels, |rights| rights.moderator), |nav| {
                        nav.child(
                            div()
                                .mx(px(10.))
                                .my(px(8.))
                                .h(px(1.))
                                .bg(color("--border-subtle")),
                        )
                        .child(self.sidebar_item(
                            "channel-settings-delete",
                            delete_label,
                            false,
                            true,
                            cx,
                            |this, _| {
                                if let Some(settings) = this.channel_settings.as_mut() {
                                    settings.confirm_delete = true;
                                }
                            },
                        ))
                    }),
            );
        let page: AnyElement = match section {
            Section::Overview => self.overview(open, &channel, cx),
            Section::Permissions => self.channel_permissions_page(&channel, cx),
            Section::Invites => self.channel_invites_page(channel_id, cx),
            Section::Integrations => self.channel_integrations_page(channel_id, cx),
        };
        let close = close_tools(
            "channel-settings-close",
            cx.listener(|this, _, _, cx| {
                if !this.channel_settings_dirty(cx) {
                    this.channel_settings = None;
                }
                cx.notify();
            }),
        );
        let notice = dirty.then(|| {
            div()
                .absolute()
                .left_0()
                .bottom_0()
                .w_full()
                .max_w(px(740.))
                .px(px(20.))
                .pb(px(20.))
                .child(
                    div()
                        .h(px(54.))
                        .pl(px(16.))
                        .pr(px(10.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--background-surface-highest"))
                        .shadow(vec![gpui::BoxShadow {
                            color: gpui::hsla(0., 0., 0., 0.2),
                            offset: gpui::point(px(0.), px(2.)),
                            blur_radius: px(10.),
                            spread_radius: px(0.),
                            inset: false,
                        }])
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(16.))
                                .line_height(px(20.))
                                .font_weight(FontWeight(500.))
                                .text_color(gpui::white())
                                .child(dc_intl::tr("Careful \u{2014} you have unsaved changes!")),
                        )
                        .child(
                            div()
                                .id("channel-settings-reset")
                                .min_w(px(60.))
                                .px(px(4.))
                                .h(px(32.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-brand"))
                                .hover(|style| style.underline())
                                .child(dc_intl::tr("Reset"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.reset_channel_settings(cx)),
                                ),
                        )
                        .child(
                            div()
                                .id("channel-settings-save")
                                .ml(px(10.))
                                .h(px(32.))
                                .px(px(11.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(gpui::rgba(0xffffff14))
                                .bg(color("--control-connected-background-default"))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .text_color(gpui::white())
                                .child(dc_intl::tr("Save Changes"))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.save_channel_settings(cx)),
                                ),
                        ),
                )
        });
        let content = content_region(view)
            .child(
                div()
                    .id("channel-settings-scroller")
                    .mt(px(32.))
                    .w_full()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&open.scroll)
                    .flex()
                    // Stretched, the page would be exactly as tall as the scroller and never scroll.
                    .items_start()
                    .child(
                        // `contentColumn_jnk11m contentColumnDefault_jnk11m`.
                        div()
                            .flex_none()
                            .w(px(view.column))
                            .pt(px(60.))
                            .px(px(40.))
                            .pb(px(80.))
                            .child(page),
                    ),
            )
            .child(super::scrollbar::auto_vertical_fade(open.scroll.clone()))
            // ESC holds its place while the page scrolls (`tools_jnk11m` is `position: fixed`).
            .child(
                div()
                    .absolute()
                    .left(px(view.tools_left))
                    .top(px(32.))
                    .child(close),
            )
            .children(notice);
        // A layer of the layer stack: it enters from `scale(1.1)` and opacity 0 (module 596339).
        let pose = crate::ui::motion::layer_pose("channel-settings");
        Some(
            deferred(
                div()
                    .parity("channel-settings")
                    .id("channel-settings")
                    .opacity(pose.opacity)
                    .paint_scale(pose.scale, gpui::point(0.5, 0.5))
                    .occlude()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(solid("--background-base-lowest"))
                    .flex()
                    .child(sidebar)
                    .child(content)
                    .child({
                        let bar = div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .w_full()
                            .h(px(32.))
                            .window_control_area(gpui::WindowControlArea::Drag);
                        #[cfg(target_os = "macos")]
                        let bar = bar.child(crate::mac_titlebar::fill_target());
                        bar
                    })
                    .child(div().absolute().top_0().right_0().child(window_controls())),
            )
            .with_priority(1)
            .stacked()
            .into_any_element(),
        )
    }

    /// "Delete Channel" (`hCHzAr`): `DELETE /channels/{id}`, then the server's first channel.
    pub(super) fn delete_channel_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.channel_settings.as_ref()?;
        if !open.confirm_delete {
            return None;
        }
        let channel = open.channel;
        let name = open.saved.name.clone();
        let parent = self.settings_channel(channel).and_then(|known| known.parent_id);
        let delete_title = if open.kind == ChannelKind::Category {
            dc_intl::t("ifbXnL")
        } else if self.thread_rights(channel).is_some_and(|rights| rights.forum_post) {
            dc_intl::t("nEOg1N")
        } else if is_thread_kind(open.kind) {
            dc_intl::t("H7vTe2")
        } else {
            dc_intl::t("8D8Rsb")
        };
        Some(super::modal::render_small(
            super::modal::Spec {
                id: "delete-channel-modal",
                title: delete_title.into(),
                subtitle: Some(
                    div()
                        .w_full()
                        .child(super::bold_message(
                            "a6Gz9J",
                            &[("channelName", dc_intl::Arg::Str(format!("#{name}").into()))],
                            FontWeight(600.),
                        ))
                        .into_any_element(),
                ),
                body: None,
                buttons: vec![
                    super::modal::button(
                        "delete-channel-cancel",
                        dc_intl::t("ETE/oC"),
                        super::modal::Tone::Secondary,
                        |this, _, _| {
                            if let Some(settings) = this.channel_settings.as_mut() {
                                settings.confirm_delete = false;
                            }
                        },
                    ),
                    super::modal::button(
                        "delete-channel-confirm",
                        delete_title,
                        super::modal::Tone::Critical,
                        move |this, _, _| {
                            let _ = this.requests.send(Request::Rest {
                                key: Some(super::saved::TELL_REFUSAL.to_owned()),
                                method: reqwest::Method::DELETE,
                                route: format!("/channels/{channel}"),
                                body: None,
                            });
                            let of_thread = this
                                .channel_settings
                                .take()
                                .is_some_and(|open| is_thread_kind(open.kind));
                            if let Some(guild) = this.guild {
                                this.select(guild, parent.filter(|_| of_thread));
                            }
                        },
                    ),
                ],
                close: Box::new(|this, _, _| {
                    if let Some(settings) = this.channel_settings.as_mut() {
                        settings.confirm_delete = false;
                    }
                }),
            },
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        IS_SPOILER_CHANNEL, Values, channel_settings_patch_body, overview_name_label,
        overview_topic_label, should_slug_channel_name, slowmode_label, thread_settings_patch_body,
    };
    use dc_state::ChannelKind;

    #[test]
    fn slowmode_labels_read_like_the_list() {
        assert_eq!(slowmode_label(0), "Off");
        assert_eq!(slowmode_label(5), "5 seconds");
        assert_eq!(slowmode_label(60), "1 minute");
        assert_eq!(slowmode_label(120), "2 minutes");
        assert_eq!(slowmode_label(3600), "1 hour");
        assert_eq!(slowmode_label(21600), "6 hours");
    }

    #[test]
    fn only_text_like_channels_slug_names() {
        assert!(should_slug_channel_name(ChannelKind::Text));
        assert!(should_slug_channel_name(ChannelKind::Other(5)));
        assert!(should_slug_channel_name(ChannelKind::Other(15)));
        assert!(should_slug_channel_name(ChannelKind::Other(16)));
        assert!(!should_slug_channel_name(ChannelKind::Voice));
        assert!(!should_slug_channel_name(ChannelKind::Category));
        assert!(!should_slug_channel_name(ChannelKind::Other(13)));
    }

    #[test]
    fn patch_bodies_preserve_voice_category_names_and_per_type_fields() {
        let base = Values {
            name: "General Voice".to_owned(),
            topic: "Hello".to_owned(),
            slowmode: 10,
            spoiler: true,
            nsfw: true,
            archive: 1440,
            bitrate: 96_000,
            video_quality_mode: 2,
            user_limit: 15,
            rtc_region: Some("rotterdam".to_owned()),
            default_forum_layout: 2,
            default_sort_order: 1,
            invitable: true,
        };
        let edited = Values {
            name: " Renamed ".to_owned(),
            archive: 60,
            spoiler: false,
            ..base.clone()
        };
        let (thread_name, thread_body) =
            thread_settings_patch_body(&edited, &base, IS_SPOILER_CHANNEL | 2, false);
        assert_eq!(thread_name, "Renamed");
        assert_eq!(
            thread_body,
            serde_json::json!({ "name": "Renamed", "auto_archive_duration": 60, "flags": 2 })
        );
        let (_, reopened) = thread_settings_patch_body(&edited, &edited, 0, true);
        assert_eq!(reopened["archived"], false);
        let (cat_name, cat_body) = channel_settings_patch_body(ChannelKind::Category, &base, 0);
        assert_eq!(cat_name, "General Voice");
        assert_eq!(cat_body, serde_json::json!({ "name": "General Voice" }));

        let (voice_name, voice_body) = channel_settings_patch_body(ChannelKind::Voice, &base, 0);
        assert_eq!(voice_name, "General Voice");
        assert!(voice_body.get("topic").is_none());
        assert_eq!(voice_body["bitrate"], 96_000);
        assert_eq!(voice_body["user_limit"], 15);
        assert_eq!(voice_body["nsfw"], true);

        let (text_name, text_body) = channel_settings_patch_body(ChannelKind::Text, &base, 0);
        assert_eq!(text_name, "general-voice");
        assert_eq!(text_body["nsfw"], true);
        assert!(text_body.get("bitrate").is_none());

        let (_, forum_body) = channel_settings_patch_body(ChannelKind::Other(15), &base, 0);
        assert_eq!(forum_body["default_forum_layout"], 2);
        assert_eq!(forum_body["default_sort_order"], 1);
    }

    #[test]
    fn overview_labels_match_category_and_forum_intl_keys() {
        assert_eq!(overview_name_label(ChannelKind::Category), dc_intl::t("OCAkGP"));
        assert_eq!(overview_name_label(ChannelKind::Text), dc_intl::t("PVbHDl"));
        assert_eq!(overview_name_label(ChannelKind::Other(15)), dc_intl::t("PVbHDl"));
        assert_eq!(overview_topic_label(ChannelKind::Other(15)), dc_intl::t("yR6HwZ"));
        assert_eq!(overview_topic_label(ChannelKind::Other(16)), dc_intl::t("yR6HwZ"));
        assert_eq!(overview_topic_label(ChannelKind::Text), dc_intl::t("X8jMDh"));
    }
}
