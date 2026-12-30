//! The account popout of the user panel (`accountPopout_g6VwXp`): the profile card with the custom status bubble, the
//! Edit Profile / status / Badges / Orbs rows and Switch Accounts; the status menu hanging off the status row
//! (`statusPickerModalMenu_nitlyF`) with its durations; and the "Set your status" modal (module 431273).
//! Measured in `design/dom/popouts/profile-status-darker-cozy.json`, `profile-status-durations-darker-cozy.json`
//! and `design/dom/modals/custom-status-darker-cozy.json`.
//!
//! A choice is written to the account's proto settings (`status`, message 11): the whole message goes in the PATCH
//! (`dc_proto::settings::set_status`), as `updateStatus` in module 827827 does.

use super::modal::{self, Tone};
use super::motion::{PopKind, PopSide, Popout as _};
use super::{Root, avatar_source, color, icon, status_dot_large};
use crate::editor::{Editor, EditorEvent};
use crate::net::Request;
use dc_proto::settings::CustomStatus;
use gpui::{
    AnyElement, BoxShadow, Context, Entity, Focusable, FontWeight, Hsla, IntoElement, MouseButton,
    SharedString, Subscription, Window, anchored, deferred, div, hsla, img, linear_color_stop,
    linear_gradient, point, prelude::*, px, svg,
};
use serde_json::json;

pub(super) const HOUR: u64 = 3_600_000;
const MINUTE: u64 = 60_000;
/// "For 15 Minutes" ... "Forever": the durations of the status menu, in milliseconds (`None`: until changed).
pub(super) const DURATIONS: [(&str, Option<u64>); 6] = [
    ("For 15 Minutes", Some(15 * MINUTE)),
    ("For 1 Hour", Some(HOUR)),
    ("For 8 Hours", Some(8 * HOUR)),
    ("For 24 Hours", Some(24 * HOUR)),
    ("For 3 Days", Some(72 * HOUR)),
    ("Forever", None),
];

const QUIET_MODE: &str = "quiet-mode";

fn duration_label(index: usize) -> &'static str {
    match index {
        0 => dc_intl::t!("8ot6gv"),
        1 => dc_intl::t!("UMWBZr"),
        2 => dc_intl::t!("EpAXPC"),
        3 => dc_intl::t!("755t4q"),
        4 => dc_intl::t!("f3/1ch"),
        _ => dc_intl::t!("46dqJY"),
    }
}

fn status_label_and_detail(key: &str) -> (&'static str, Option<&'static str>) {
    match key {
        "idle" => (dc_intl::t!("qWbtVU"), None),
        "dnd" => (dc_intl::t!("jaNpQH"), Some(dc_intl::t!("tq/fMK"))),
        "invisible" => (dc_intl::t!("bg24HO"), Some(dc_intl::t!("zPc6Mc"))),
        _ => (dc_intl::t!("WbGtnH"), None),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ResolvedCustomStatus {
    pub(super) text: String,
    pub(super) emoji_id: Option<String>,
    pub(super) emoji_name: Option<String>,
    pub(super) animated: bool,
}

fn custom_status_from_activity(activity: &serde_json::Value) -> Option<ResolvedCustomStatus> {
    let text = activity["state"]
        .as_str()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let eid = activity["emoji"]["id"]
        .as_u64()
        .or_else(|| activity["emoji"]["id"].as_str()?.parse().ok())
        .filter(|&id| id != 0);
    let emoji_name = activity["emoji"]["name"]
        .as_str()
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    if text.is_empty() && eid.is_none() && emoji_name.is_none() {
        return None;
    }
    let animated = eid.is_some_and(|_| activity["emoji"]["animated"].as_bool().unwrap_or(false));
    Some(ResolvedCustomStatus {
        text,
        emoji_id: eid.map(|id| id.to_string()),
        emoji_name,
        animated,
    })
}

/// When a status chosen at `now_ms` for `duration` lapses; zero for never.
pub(super) fn expires_at(now_ms: u64, duration: Option<u64>) -> u64 {
    duration.map_or(0, |duration| now_ms + duration)
}

/// What the custom status modal clears the status after (`$.SX` in module 403918, in the order of its list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClearAfter {
    Today,
    Hours4,
    Hour1,
    Minutes30,
    Never,
}

impl ClearAfter {
    const ALL: [ClearAfter; 5] = [
        ClearAfter::Today,
        ClearAfter::Hours4,
        ClearAfter::Hour1,
        ClearAfter::Minutes30,
        ClearAfter::Never,
    ];

    /// `z` in module 431273: Today is a day from now.
    pub(super) fn millis(self) -> Option<u64> {
        match self {
            ClearAfter::Today => Some(24 * HOUR),
            ClearAfter::Hours4 => Some(4 * HOUR),
            ClearAfter::Hour1 => Some(HOUR),
            ClearAfter::Minutes30 => Some(30 * MINUTE),
            ClearAfter::Never => None,
        }
    }

    /// The choice that matches a status already set to lapse at `expires_ms` (`useState` in module 431273).
    pub(super) fn from_expiry(expires_ms: u64, now_ms: u64, same_day: bool) -> Self {
        if expires_ms == 0 {
            return ClearAfter::Never;
        }
        if !same_day {
            return ClearAfter::Today;
        }
        let left = expires_ms.saturating_sub(now_ms);
        [ClearAfter::Minutes30, ClearAfter::Hour1, ClearAfter::Hours4]
            .into_iter()
            .find(|choice| choice.millis().is_some_and(|millis| left <= millis))
            .unwrap_or(ClearAfter::Today)
    }
}

/// The popout and what hangs off it.
pub(super) struct StatusPopout {
    /// Which submenu is open: the status list, or the durations of one of its statuses.
    pub submenu: Submenu,
    /// How far down the window the pointer entered the row whose submenu is open.
    pub entered_at: f32,
    /// Prompt shown in the empty status bubble (`useMemo` in module 645507).
    pub prompt: &'static str,
}

impl Default for StatusPopout {
    fn default() -> Self {
        Self {
            submenu: Submenu::None,
            entered_at: 0.,
            prompt: super::profile_editor::random_prompt(),
        }
    }
}

/// `DismissibleContent.DISPLAY_NAME_STYLES_FLYWHEEL_EDIT_PROFILE_NEW_BADGE`: the NEW on Edit Profile.
const EDIT_PROFILE_NEW_BADGE: u16 = 773;
/// The account popout's Orbs row (module 362862).
const ORBCHIEVEMENTS: &str = "2026-07-orbchievements";

pub(super) fn format_orbs_label(wallet: Option<u64>, currency: u64, shop: Option<i64>) -> String {
    let balance = wallet
        .filter(|&w| w > 0)
        .or_else(|| (currency > 0).then_some(currency))
        .or_else(|| shop.filter(|&b| b > 0).map(|b| b as u64))
        .or(wallet)
        .or_else(|| shop.map(|b| b.max(0) as u64))
        .unwrap_or(0);
    dc_intl::format("8xDISf", &[("balance", balance.to_string().into())])
}

fn tinted_icon(name: &str, size: f32, tint: impl Into<Hsla>) -> gpui::Svg {
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(size))
        .flex_none()
        .text_color(tint)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) enum Submenu {
    #[default]
    None,
    Statuses,
    /// The durations of a presence status or Focus Mode.
    Durations(&'static str),
    Accounts,
    PluginStatusPresets,
}

/// The emoji of a custom status: a custom emoji's id (zero for a unicode emoji), its name (the characters of a unicode
/// emoji) and whether it moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StatusEmoji {
    pub id: u64,
    pub name: String,
    pub animated: bool,
}

/// The hint of the status field when the modal did not come from a bubble's prompt (`xod367`).
const STATUS_HINT: &str = "What's on your mind?";
/// `maxLength: 128` of the status field (module 431273).
pub(super) const STATUS_MAX: usize = 128;

pub(super) struct CustomStatusModal {
    pub input: Entity<Editor>,
    pub clear: ClearAfter,
    pub custom_clear: Option<(Option<u64>, String)>,
    pub clear_open: bool,
    /// The prompt of the bubble that opened the modal (module 645507): its label is the field's hint.
    pub prompt: Option<&'static str>,
    pub emoji: Option<StatusEmoji>,
    _events: Subscription,
}

/// Account Focus Mode (modules 970931 and 340137). This only affects
/// notifications. It never changes presence or the keyboard focus.
#[derive(Default)]
pub(super) struct FocusMode {
    timer: Option<gpui::Task<()>>,
    active: bool,
    serial: u64,
    pending: Option<FocusWrite>,
}

struct FocusWrite {
    account: dc_state::Id,
    before: Option<u64>,
    requested: Option<u64>,
}

fn focus_detail(until: Option<u64>, now: u64) -> String {
    if let Some(deadline) = until
        && deadline > now
        && let Ok(ms) = i64::try_from(deadline)
    {
        let end = super::timestamps::intl_format(ms, "Mdjm");
        dc_intl::format("BWD8fs", &[("endTime", end.into())])
    } else {
        dc_intl::t("Br1q+x").to_owned()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// `PATCH` of the proto settings, the one write behind every status change (`ENDPOINTS.md`: `settings-proto/:arg0`).
const SETTINGS_PROTO_ROUTE: &str = "/users/@me/settings-proto/1";

/// The body of that `PATCH`: the changed part of `PreloadedUserSettings`, base64 encoded.
fn settings_proto_body(patch: &str) -> serde_json::Value {
    json!({"settings": patch})
}

/// What Save writes (`updateSetting` of module 431273): nothing to keep (no text and no emoji) clears the custom status.
fn custom_status_to_save(
    text: String,
    emoji: Option<&StatusEmoji>,
    expires_at_ms: u64,
) -> Option<CustomStatus> {
    if text.is_empty() && emoji.is_none() {
        return None;
    }
    Some(CustomStatus {
        text,
        emoji_id: emoji.map_or(0, |emoji| emoji.id),
        emoji_name: emoji.map_or_else(String::new, |emoji| emoji.name.clone()),
        expires_at_ms,
    })
}

/// The clock reading of a moment `after` milliseconds from now, as the clear-after labels write it.
fn clear_time(after: u64) -> (String, bool) {
    let then = chrono::Local::now() + chrono::Duration::milliseconds(after as i64);
    let same_day = then.date_naive() == chrono::Local::now().date_naive();
    (super::settings::prefs::clock(&then), same_day)
}

/// `V` in module 431273: the label of the dropdown's trigger.
fn clear_label(choice: ClearAfter) -> String {
    match choice.millis() {
        None => dc_intl::tr("Don't clear").to_owned(),
        Some(after) => {
            let (time, same_day) = clear_time(after);
            if same_day {
                dc_intl::format("+3jw2j", &[("time", time.into())])
            } else {
                dc_intl::format("/Avy4C", &[("time", time.into())])
            }
        }
    }
}

/// The dropdown's rows: `24 hours (tomorrow at 8:48 AM)`.
fn clear_option(choice: ClearAfter) -> String {
    let span = match choice {
        ClearAfter::Today => dc_intl::t("W0+LsV").to_owned(),
        ClearAfter::Hours4 => dc_intl::t("5CNt/M").to_owned(),
        ClearAfter::Hour1 => dc_intl::t("GA/d4I").to_owned(),
        ClearAfter::Minutes30 => dc_intl::humanize(30 * 60 * 1000, false),
        ClearAfter::Never => return dc_intl::tr("Don't clear").to_owned(),
    };
    let (time, same_day) = clear_time(choice.millis().unwrap_or(0));
    let when = if same_day {
        time
    } else {
        dc_intl::format("DN91Jz", &[("time", time.into())])
    };
    format!("{span} ({when})")
}

fn menu_surface(cx_name: &str) -> gpui::Rgba {
    color(cx_name)
}

impl Root {
    pub(super) fn toggle_status_popout(&mut self, cx: &mut Context<Self>) {
        let opening = self.status_popout.is_none();
        self.status_popout = match self.status_popout {
            Some(_) => None,
            None => {
                self.close_competing_popouts(super::keyboard::Layer::StatusPopout);
                Some(StatusPopout::default())
            }
        };
        if opening {
            if let Some(me) = self.stores.current_user.as_ref().map(|user| user.id) {
                self.fetch_user_profile(
                    me,
                    format!(
                        "/users/{me}/profile?type=popout&with_mutual_guilds=false&with_mutual_friends=false&with_mutual_friends_count=false"
                    ),
                );
                self.request_profile_images(me);
                if let Some(custom) = self.resolve_custom_status(me)
                    && let Some(eid) = custom.emoji_id
                {
                    let animate = custom.animated && self.pref_on("animate_emojis", true);
                    let key = if animate {
                        format!("custom-animated:{eid}")
                    } else {
                        format!("custom:{eid}")
                    };
                    let url = if animate {
                        format!("https://cdn.discordapp.com/emojis/{eid}.webp?size=96&animated=true")
                    } else {
                        format!("https://cdn.discordapp.com/emojis/{eid}.webp?size=96")
                    };
                    if !self.images.contains_key(&key) {
                        self.request_image(key, url);
                    }
                }
            }
            self.prepare_live_activities(cx);
            self.quests_refresh_balance_if_missing();
        }
        cx.notify();
    }

    /// `updateStatus`: the status and when it lapses, written to the account.
    pub(super) fn choose_status(
        &mut self,
        status: &str,
        duration: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let now = now_ms();
        let patch = self
            .stores
            .set_status(status, expires_at(now, duration), now);
        self.patch_settings(patch);
        self.refresh_own_presence();
        self.ring_reconcile(cx);
        self.status_popout = None;
        cx.notify();
    }

    /// `StatusSettings.updateSetting(status)` without touching the status popout (the AutoDNDWhilePlaying plugin).
    pub(super) fn set_status_quietly(&mut self, status: &str, cx: &mut Context<Self>) {
        let now = now_ms();
        let patch = self.stores.set_status(status, expires_at(now, None), now);
        self.patch_settings(patch);
        self.refresh_own_presence();
        self.ring_reconcile(cx);
        cx.notify();
    }

    pub(super) fn patch_settings(&mut self, patch: String) {
        if patch.is_empty() {
            return;
        }
        // Headless runs set this so a scripted click can never change the account's visible status.
        #[cfg(feature = "capture")]
        if std::env::var_os("GRAVECORD_NO_SETTINGS_WRITE").is_some() {
            return;
        }
        self.send_settings_patch(patch, None);
    }

    fn send_settings_patch(&self, patch: String, key: Option<String>) -> bool {
        !patch.is_empty()
            && self
                .requests
                .send(Request::Rest {
                    key,
                    method: reqwest::Method::PATCH,
                    route: SETTINGS_PROTO_ROUTE.to_owned(),
                    body: Some(settings_proto_body(&patch)),
                })
                .is_ok()
    }

    pub(super) fn can_change_focus_mode(&self) -> bool {
        self.stores.settings_loaded()
            && self.stores.current_user.is_some()
            && self.focus_mode.pending.is_none()
    }

    pub(super) fn toggle_focus_mode(&mut self, cx: &mut Context<Self>) {
        self.choose_focus_mode((!self.stores.notification_quiet_mode()).then_some(0), cx);
    }

    fn choose_focus_mode(&mut self, until: Option<u64>, cx: &mut Context<Self>) {
        if !self.can_change_focus_mode() {
            return;
        }
        let Some(account) = self.stores.current_user.as_ref().map(|user| user.id) else {
            return;
        };
        let before = self.stores.focus_mode_until();
        if before == until {
            return;
        }
        let patch = self.stores.set_focus_mode(until);
        self.focus_mode.serial = self.focus_mode.serial.wrapping_add(1);
        let serial = self.focus_mode.serial;
        self.focus_mode.pending = Some(FocusWrite {
            account,
            before,
            requested: until,
        });
        self.refresh_focus_mode(cx);
        #[cfg(feature = "capture")]
        if std::env::var_os("GRAVECORD_NO_SETTINGS_WRITE").is_some() {
            self.focus_mode_answered(serial, true, cx);
            return;
        }
        let key = format!("focus-mode:{serial}");
        if !self.send_settings_patch(patch, Some(key)) {
            self.focus_mode_answered(serial, false, cx);
        }
    }

    pub(super) fn focus_mode_answered(&mut self, serial: u64, ok: bool, cx: &mut Context<Self>) {
        if serial != self.focus_mode.serial {
            return;
        }
        let Some(write) = self.focus_mode.pending.take() else {
            return;
        };
        cx.notify();
        if self.stores.current_user.as_ref().map(|user| user.id) != Some(write.account)
            || self.stores.focus_mode_until() != write.requested
        {
            return;
        }
        if ok {
            let label = if write.requested.is_some() {
                "WzZCGq"
            } else {
                "0lKQEi"
            };
            self.show_success_toast(dc_intl::t(label).to_owned(), cx);
        } else {
            // Revert just these two fields, retaining unrelated settings changes.
            self.stores.set_focus_mode(write.before);
            self.refresh_focus_mode(cx);
            self.put_critical_toast(dc_intl::t("gvNWWr").to_owned(), cx);
        }
    }

    /// Reads already compare the deadline to the wall clock. Wake up the
    /// UI and any pending calls too, even when the gateway stays silent.
    pub(super) fn refresh_focus_mode(&mut self, cx: &mut Context<Self>) {
        let account = self.stores.current_user.as_ref().map(|user| user.id);
        if self
            .focus_mode
            .pending
            .as_ref()
            .is_some_and(|write| Some(write.account) != account)
        {
            self.focus_mode.pending = None;
        }
        self.focus_mode.timer = None;
        let active = self.stores.notification_quiet_mode();
        if self.focus_mode.active != active {
            self.focus_mode.active = active;
            if active {
                self.cancel_pending_notifications();
            }
            self.ring_reconcile(cx);
        }
        cx.notify();
        let now = now_ms();
        if let Some(until) = self.stores.focus_mode_until().filter(|end| *end > now) {
            let delay = std::time::Duration::from_millis((until - now).min(72 * HOUR));
            self.focus_mode.timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |this, cx| {
                    if this.stores.current_user.as_ref().map(|user| user.id) == account
                        && this.stores.focus_mode_until() == Some(until)
                    {
                        this.refresh_focus_mode(cx);
                    }
                });
            }));
        }
    }

    pub(super) fn open_custom_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_custom_status_with(None, window, cx);
    }

    /// The "Set your status" modal (module 431273), from the add button of a status bubble with its `prompt`.
    pub(super) fn open_custom_status_with(
        &mut self,
        prompt: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.stores.status_state();
        let current = state.as_ref().and_then(|state| state.custom.clone());
        let resolved = self
            .stores
            .current_user
            .as_ref()
            .and_then(|user| self.resolve_custom_status(user.id));
        if let Some(me) = self.stores.me().map(|user| user.id) {
            self.fetch_user_profile(me, format!("/users/{me}/profile?type=popout&with_mutual_guilds=false&with_mutual_friends=false&with_mutual_friends_count=false"));
            self.request_profile_images(me);
        }
        let input = cx.new(|cx| {
            let mut editor = Editor::new(super::editor_style(), cx);
            editor.set_placeholder_message(prompt.unwrap_or(STATUS_HINT));
            editor.set_single_line(true);
            editor.set_max_utf16(STATUS_MAX);
            if let Some(custom) = &resolved {
                editor.set_text(&custom.text);
            }
            editor
        });
        let events = cx.subscribe(&input, |this, input, event: &EditorEvent, cx| {
            match event {
                // Enter clears the field before it reports, so the text goes back before it is read.
                EditorEvent::Submit(text) => {
                    input.update(cx, |editor, _| editor.set_text(text));
                    this.save_custom_status(cx)
                }
                EditorEvent::Cancel => this.custom_status = None,
                EditorEvent::Edited => {}
            }
            cx.notify();
        });
        window.focus(&input.read(cx).focus_handle(cx), cx);
        let clear = match &current {
            Some(custom) => {
                let now = now_ms();
                let same_day = custom.expires_at_ms != 0
                    && chrono::DateTime::from_timestamp_millis(custom.expires_at_ms as i64)
                        .is_some_and(|then| {
                            then.with_timezone(&chrono::Local).date_naive()
                                == chrono::Local::now().date_naive()
                        });
                ClearAfter::from_expiry(custom.expires_at_ms, now, same_day)
            }
            None => ClearAfter::Today,
        };
        let me_resolved = self
            .stores
            .current_user
            .as_ref()
            .and_then(|u| self.resolve_custom_status(u.id));
        let emoji = current
            .as_ref()
            .filter(|custom| custom.emoji_id != 0 || !custom.emoji_name.is_empty())
            .map(|custom| StatusEmoji {
                id: custom.emoji_id,
                name: custom.emoji_name.clone(),
                animated: me_resolved
                    .as_ref()
                    .is_some_and(|resolved| resolved.animated),
            })
            .or_else(|| {
                me_resolved.and_then(|resolved| {
                    let id = resolved
                        .emoji_id
                        .as_deref()
                        .and_then(|id| id.parse::<u64>().ok())
                        .unwrap_or(0);
                    let name = resolved.emoji_name.unwrap_or_default();
                    (id != 0 || !name.is_empty()).then_some(StatusEmoji {
                        id,
                        name,
                        animated: resolved.animated,
                    })
                })
            });
        self.custom_status = Some(CustomStatusModal {
            input,
            clear,
            custom_clear: None,
            clear_open: false,
            prompt,
            emoji,
            _events: events,
        });
        self.status_popout = None;
        cx.notify();
    }

    /// Save: the text and when to clear it; an empty text clears the custom status (`updateSetting(undefined)`).
    fn save_custom_status(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.custom_status.take() else {
            return;
        };
        let text = open.input.read(cx).text().trim().to_owned();
        let now = now_ms();
        let after_ms = match open.custom_clear {
            Some((ms, _)) => ms,
            None => open.clear.millis(),
        };
        let custom = custom_status_to_save(
            text,
            open.emoji.as_ref(),
            after_ms.map_or(0, |after| now + after),
        );
        let patch = self.stores.set_custom_status(custom.as_ref(), now);
        self.patch_settings(patch);
        self.refresh_own_presence();
        cx.notify();
    }

    /// The status emoji picked in the picker: the modal keeps it until Save.
    pub(super) fn set_status_emoji(&mut self, emoji: StatusEmoji, cx: &mut Context<Self>) {
        if let Some(open) = self.custom_status.as_mut() {
            open.emoji = Some(emoji);
        }
        cx.notify();
    }

    pub(super) fn resolve_custom_status(&self, user: dc_state::Id) -> Option<ResolvedCustomStatus> {
        self.resolve_custom_status_in(user, None)
    }

    pub(super) fn resolve_custom_status_in(
        &self,
        user: dc_state::Id,
        guild: Option<dc_state::Id>,
    ) -> Option<ResolvedCustomStatus> {
        if !self.shows_presence(user) {
            return None;
        }
        let guild_animated = |eid: u64| -> bool {
            self.stores
                .guilds
                .iter()
                .flat_map(|guild| guild.emojis.iter())
                .find(|emoji| emoji.id == eid)
                .is_some_and(|emoji| emoji.animated)
        };
        let live = [guild, None].into_iter().find_map(|scope| {
            self.stores
                .presence
                .get(user, scope)?
                .activities
                .iter()
                .find(|entry| entry["type"].as_u64() == Some(4))
        });
        let state_custom = self
            .stores
            .current_user
            .as_ref()
            .filter(|current| current.id == user)
            .and_then(|_| self.stores.status_state())
            .and_then(|state| state.custom)
            .filter(|custom| {
                !custom.text.is_empty() || custom.emoji_id != 0 || !custom.emoji_name.is_empty()
            });
        if let Some(custom) = state_custom {
            let live_anim = live
                .and_then(|a| a["emoji"]["animated"].as_bool())
                .unwrap_or(false);
            let emoji_id = (custom.emoji_id != 0).then(|| custom.emoji_id.to_string());
            let emoji_name = (!custom.emoji_name.is_empty()).then_some(custom.emoji_name);
            let animated =
                custom.emoji_id != 0 && (live_anim || guild_animated(custom.emoji_id));
            return Some(ResolvedCustomStatus {
                text: custom.text,
                emoji_id,
                emoji_name,
                animated,
            });
        }
        let mut status = custom_status_from_activity(live?)?;
        if let Some(id) = status.emoji_id.as_deref().and_then(|id| id.parse().ok()) {
            status.animated |= guild_animated(id);
        }
        Some(status)
    }

    fn status_row_label(&self) -> &'static str {
        status_label_and_detail(self.live_status()).0
    }

    /// One row of the popout's menus: icon, label, and a chevron when it opens something.
    #[allow(clippy::too_many_arguments)]
    fn popout_row(
        &self,
        id: &'static str,
        leading: AnyElement,
        label: impl Into<SharedString>,
        trailing: Option<AnyElement>,
        open: bool,
        palette: &super::dm_profile::Palette,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Root, &mut Window, &mut Context<Root>) + 'static,
        hover: Submenu,
    ) -> AnyElement {
        let strong: Hsla = palette.token("--text-strong").into();
        let default: Hsla = palette.token("--interactive-text-default").into();
        let hover_bg = palette.token(if palette.themed {
            "--user-profile-background-hover"
        } else {
            "--interactive-background-hover"
        });
        div()
            .id(id)
            .h(px(32.))
            .px(px(8.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .text_size(px(14.))
            .line_height(px(16.))
            .font_weight(FontWeight(500.))
            .text_color(if open { strong } else { default })
            .when(open, |this| this.bg(hover_bg))
            .hover(move |style| style.bg(hover_bg).text_color(strong))
            // `.menuItemIcon_nitlyF`: a 16px slot with the icon in its middle.
            .child(
                div()
                    .size(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(leading),
            )
            .child(div().flex_1().min_w(px(0.)).truncate().child(label.into()))
            .children(trailing)
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                if *hovered && let Some(popout) = this.status_popout.as_mut() {
                    popout.submenu = hover;
                    popout.entered_at = f32::from(window.mouse_position().y);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                run(this, window, cx);
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    pub(super) fn status_popout_layer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let popout = self.status_popout.as_ref()?;
        let user = self.stores.current_user.clone().unwrap_or_default();
        let (avatar_key, avatar_url) = avatar_source(&user);
        if !self.images.contains_key(&avatar_key) && user.id != 0 {
            self.want_image(avatar_key, avatar_url, cx);
        }
        self.want_account_avatars(cx);
        let body = self.fetched.get(&super::profile::profile_key(user.id));
        if let Some(body) = body
            && let Some((banner_key, banner_url)) =
                super::profile_art::banner_source(user.id, None, body)
            && !self.images.contains_key(&banner_key)
        {
            self.want_image(banner_key, banner_url, cx);
        }
        if let Some(url) = user.tag.as_ref().and_then(|tag| tag.badge_url())
            && !self.images.contains_key(&url)
        {
            self.want_image(url.clone(), url, cx);
        }
        let palette = self.profile_palette(user.id, None, false);
        let themed = palette.theme.is_some();
        let light = palette
            .theme
            .as_ref()
            .is_some_and(super::profile_theme::ProfileTheme::light);
        let strong: Hsla = palette.text;
        let default: Hsla = palette.token("--text-default").into();
        let subtle: Hsla = palette.subtle;
        let banner = if palette.themed {
            palette.top
        } else {
            self.banner_color(&user)
        };
        let custom_status = self.resolve_custom_status(user.id);
        let status = self.live_status().to_owned();
        let icon_default: Hsla = palette.token("--interactive-text-default").into();
        let icon_muted: Hsla = palette.token("--interactive-icon-default").into();
        let menu_bg = palette.token(if themed {
            "--user-profile-overlay-background"
        } else {
            "--background-surface-highest"
        });
        let menu_border = palette.token("--user-profile-border");
        let sep_color = palette.token(if themed {
            "--user-profile-border"
        } else {
            "--border-subtle"
        });
        let pencil = tinted_icon("pm_edit", 16., icon_default).into_any_element();
        let chevron = || {
            div()
                .w(px(24.))
                .flex()
                .justify_end()
                .child(tinted_icon("pm_chevron", 16., icon_muted))
                .into_any_element()
        };
        let new_badge = div()
            .h(px(16.))
            .px(px(8.))
            .rounded(px(8.))
            .bg(color("--brand-500"))
            .text_size(px(12.))
            .line_height(px(16.))
            .font_weight(FontWeight(600.))
            .text_color(gpui::white())
            .child(dc_intl::t("PHioKd"))
            .into_any_element();
        let status_icon =
            || icon(status_menu_icon(&status), 12., status_tint(&status)).into_any_element();
        let status_open = matches!(popout.submenu, Submenu::Statuses | Submenu::Durations(_));
        let dnd_bell = (status == "dnd" || self.stores.notification_quiet_mode())
            .then(|| tinted_icon("pm_dnd_bell", 12., icon_muted).into_any_element());

        let banner_img = self.profile_banner_image_in(user.id, None);
        let live_banner = self.live_banner_in(user.id, None, 300., 105., cx);
        let header = div()
            .relative()
            .flex_none()
            .h(px(140.))
            .child(
                div()
                    .h(px(105.))
                    .rounded_t(px(6.))
                    .overflow_hidden()
                    .relative()
                    .bg(banner)
                    .children(banner_img.map(|image| {
                        img(image)
                            .size_full()
                            .rounded_t(px(6.))
                            .object_fit(gpui::ObjectFit::Cover)
                    }))
                    .children(live_banner)
                    // Not in the pinned client: ViewIcons opens the picture (`plugin_hooks/view_icons.rs`).
                    .children(self.view_icons_banner("status-popout-banner", user.id, None, cx)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(8.))
                    .top(px(53.))
                    .size(px(92.))
                    .rounded_full()
                    .bg(palette.ring(palette.top))
                    .child(
                        div()
                            .size(px(92.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(self.with_tip(
                                "status-popout-avatar-tip",
                                super::tooltip::Tip::text(
                                    dc_intl::t!("+Xp3hq"),
                                    super::tooltip::Side::Top,
                                ),
                                div()
                                    .id("status-popout-avatar")
                                    .map(super::plugin_hooks::over_banner)
                                    .group("status-popout-avatar")
                                    .relative()
                                    .size(px(80.))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .child(self.profile_avatar_hoverable(
                                        &user,
                                        None,
                                        &status,
                                        "status-popout-avatar",
                                        cx,
                                    ))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.status_popout = None;
                                        this.open_full_profile(user.id, window, cx);
                                    })),
                                cx,
                            )),
                    ),
            )
            .child(self.status_bubble(custom_status, popout.prompt, &palette, None, cx));

        let display_name = user.display_name().to_owned();
        let pronouns = body
            .and_then(|body| body["user_profile"]["pronouns"].as_str())
            .filter(|pronouns| !pronouns.is_empty())
            .map(str::to_owned);
        let has_pronouns = pronouns.is_some();
        let has_tag = user.tag.is_some();
        let bio = body
            .and_then(|body| body["user_profile"]["bio"].as_str())
            .filter(|bio| !bio.is_empty())
            .map(str::to_owned);
        let bio = super::dm_profile::shown_bio(user.id, bio);

        let names = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id("status-popout-display-name")
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.status_popout = None;
                                this.open_full_profile(user.id, window, cx);
                            }))
                            .text_size(px(20.))
                            .line_height(px(24.))
                            .font_weight(FontWeight(600.))
                            .text_color(strong)
                            .child(super::name_styles::probed(
                                super::name_styles::name(
                                    format!("status-popout-name-{}", user.id),
                                    display_name.clone(),
                                    self.name_styles(&user, None).as_ref(),
                                    super::name_styles::Display::Animated,
                                ),
                                "profile-name-styled",
                            )),
                    )
                    // `displayNameTrailing_C2XpHA` (frame rail/account-popout): Copy Username sits 4px after the display
                    // name, not after the username.
                    .when(!self.profile_username(&user).1, |row| {
                        row.child(self.copy_username_button(user.username.clone(), cx))
                    }),
            )
            .child(
                div()
                    .min_h(px(24.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(if has_pronouns || has_tag {
                        6.
                    } else {
                        9.33
                    }))
                    .gap_y(px(2.))
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .text_color(strong)
                    .child({
                        let (shown, concealed) = self.profile_username(&user);
                        let line = div()
                            .id("status-popout-username")
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.status_popout = None;
                                this.open_full_profile(user.id, window, cx);
                            }))
                            .child(shown);
                        // Module 297413: a concealed name carries "Streamer Mode Enabled".
                        if concealed {
                            self.with_tip(
                                "status-popout-username-streamer",
                                super::tooltip::Tip::text(
                                    dc_intl::t("Br1ls3"),
                                    super::tooltip::Side::Top,
                                ),
                                line,
                                cx,
                            )
                            .into_any_element()
                        } else {
                            line.into_any_element()
                        }
                    })
                    .when_some(pronouns, |this, pronouns| {
                        let tip = super::tooltip::Tip::text(
                            dc_intl::t!("GI2A8C"),
                            super::tooltip::Side::Top,
                        )
                        .after(300);
                        let target = div()
                            .id(SharedString::from(format!("status-popout-pronouns-{}", user.id)))
                            .mr(px(2.))
                            .child(pronouns);
                        this.child(
                            div()
                                .mx(px(1.))
                                .flex_none()
                                .size(px(4.))
                                .rounded_full()
                                .bg(default),
                        )
                        .child(self.with_tip(
                            format!("status-popout-pronouns-tip-{}", user.id),
                            tip,
                            target,
                            cx,
                        ))
                    })
                    .when_some(user.tag.as_ref(), |this, tag| {
                        this.child(self.profile_server_tag_button(
                            tag,
                            &palette,
                            format!("status-popout-tag-{}", user.id),
                            cx,
                        ))
                    })
                    .children(self.badge_pill_in("status-popout", user.id, None, &palette, cx)),
            );

        let separator = || div().my(px(8.)).h(px(1.)).mx(px(8.)).bg(sep_color);
        let group = |rows: Vec<AnyElement>| {
            div()
                .p(px(8.))
                .rounded(px(8.))
                .bg(menu_bg)
                .when(themed, |this| this.border_1().border_color(menu_border))
                .flex()
                .flex_col()
                .children(rows)
        };
        let mut first_rows = vec![
            self.popout_row(
                "status-edit-profile",
                pencil,
                dc_intl::t!("s5vZlQ"),
                // `en` of module 680030: NEW until `DISPLAY_NAME_STYLES_FLYWHEEL_EDIT_PROFILE_NEW_BADGE` is dismissed,
                // which opening the editor does (`TAKE_ACTION`).
                (!self.stores.content_dismissed(EDIT_PROFILE_NEW_BADGE)).then_some(new_badge),
                false,
                &palette,
                cx,
                |this, _, cx| {
                    this.status_popout = None;
                    this.dismiss_profile_content(EDIT_PROFILE_NEW_BADGE);
                    this.open_profile_editor(cx);
                },
                Submenu::None,
            ),
            separator().into_any_element(),
            self.popout_row(
                "status-row",
                status_icon(),
                self.status_row_label(),
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .children(dnd_bell)
                        .child(chevron())
                        .into_any_element(),
                ),
                status_open,
                &palette,
                cx,
                |this, _, cx| {
                    if let Some(popout) = this.status_popout.as_mut() {
                        popout.submenu = Submenu::Statuses;
                    }
                    cx.notify();
                },
                Submenu::Statuses,
            ),
        ];
        // Module 680030: Badges needs `2026-08-badge-management` (module 643056) and the Orbs row
        // `2026-07-orbchievements` (module 362862).
        if self.badge_management() && !super::plugin_hooks::declutter::hides_account_badges() {
            let badge_target = user.id;
            let badge_username = display_name.clone();
            first_rows.extend([
                separator().into_any_element(),
                self.popout_row(
                    "status-badges",
                    tinted_icon("pm_badge", 16., icon_default).into_any_element(),
                    dc_intl::t!("l6w3Vj"),
                    None,
                    false,
                    &palette,
                    cx,
                    move |this, _, cx| {
                        this.status_popout = None;
                        this.open_badge_modal(
                            Some(badge_target),
                            Some(badge_username.clone()),
                            None,
                            true,
                            cx,
                        );
                    },
                    Submenu::None,
                ),
            ]);
        }
        if self.stores.experiments.variant(ORBCHIEVEMENTS) == Some(1)
            && !super::plugin_hooks::declutter::hides_account_orbs()
        {
            let orbs_label = format_orbs_label(
                self.orb_wallet.balance,
                self.quests.currency.shown(),
                self.shop.balance,
            );
            first_rows.extend([
                separator().into_any_element(),
                self.popout_row(
                    "status-orbs",
                    tinted_icon("pm_orbs", 16., icon_default).into_any_element(),
                    orbs_label,
                    Some(chevron()),
                    false,
                    &palette,
                    cx,
                    |this, _, cx| {
                        this.status_popout = None;
                        this.toggle_orb_wallet(cx);
                    },
                    Submenu::None,
                ),
            ]);
        }
        // Not in the pinned client: StatusPresets ends the group with the custom status and its presets.
        if super::plugin_hooks::status_presets_on() {
            let (label, emoji) = self.status_presets_row(cx);
            first_rows.extend([
                separator().into_any_element(),
                self.popout_row(
                    "status-presets",
                    emoji,
                    label,
                    Some(chevron()),
                    popout.submenu == Submenu::PluginStatusPresets,
                    &palette,
                    cx,
                    |this, window, cx| {
                        this.status_popout = None;
                        this.open_custom_status(window, cx);
                    },
                    Submenu::PluginStatusPresets,
                ),
            ]);
        }
        let first = group(first_rows);
        let mut second_rows = vec![self.popout_row(
            "status-switch-accounts",
            tinted_icon("pm_account", 16., icon_default).into_any_element(),
            dc_intl::t!("oMNyYN"),
            Some(chevron()),
            popout.submenu == Submenu::Accounts,
            &palette,
            cx,
            |this, _, cx| {
                if let Some(popout) = this.status_popout.as_mut() {
                    popout.submenu = Submenu::Accounts;
                }
                cx.notify();
            },
            Submenu::Accounts,
        )];
        if self.developer_mode() && user.id != 0 {
            let copy_id = user.id;
            second_rows.extend([
                separator().into_any_element(),
                self.popout_row(
                    "status-copy-id",
                    tinted_icon("menu_id", 16., icon_default).into_any_element(),
                    dc_intl::t!("/AXYnE"),
                    None,
                    false,
                    &palette,
                    cx,
                    move |this, _, cx| {
                        this.status_popout = None;
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                            copy_id.to_string(),
                        ));
                        cx.notify();
                    },
                    Submenu::None,
                ),
            ]);
        }
        let second = group(second_rows);

        let effect = self.profile_effect_sku_in(user.id, None).and_then(|sku| {
            let hovering = self.profile_effect_hovered("status-popout");
            self.profile_effect_layer(
                "status-popout",
                sku,
                super::profile_effects::Surface::profile(300., hovering),
                window,
                cx,
            )
        });

        let window_height = f32::from(window.viewport_size().height);
        let (frame_back, frame_front) = self.profile_frame_layers_in(
            user.id,
            None,
            304.,
            None,
            super::profile_frames::FrameSurface::Popout,
            window_height,
        );
        let framed = self
            .profile_frame_margins_in(
                user.id,
                None,
                super::profile_frames::FrameSurface::Popout,
                themed,
                window_height,
            )
            .zip(self.profile_frame_in(user.id, None));
        let height_cut = framed
            .as_ref()
            .map_or(0., |(_, frame)| frame.popout_height_cut(themed));
        let shadows = if framed.is_some() {
            vec![BoxShadow {
                color: hsla(
                    0.,
                    0.,
                    0.,
                    super::profile_frames::drop_shadow_opacity(super::theme()),
                ),
                offset: point(px(20.), px(20.)),
                blur_radius: px(30.),
                spread_radius: px(0.),
                inset: false,
            }]
        } else {
            vec![
                super::shadow_border_in(light),
                BoxShadow {
                    color: hsla(0., 0., 0., 0.24),
                    offset: point(px(0.), px(12.)),
                    blur_radius: px(24.),
                    spread_radius: px(0.),
                    inset: false,
                },
            ]
        };

        let inner = div()
            .relative()
            .rounded(px(6.))
            .overflow_hidden()
            .max_h((window.viewport_size().height - px(84. + height_cut)).max(px(160.)))
            .bg(palette.overlay)
            .pb(px(4.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(header)
            .child(
                // The body is a scroller (`Ip` with `rf` in module 993382): a tall popout scrolls under its banner.
                div()
                    .id("status-popout-body")
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(16.))
                    .pt(px(4.))
                    .pb(px(18.))
                    .flex()
                    .flex_col()
                    // "Unable to load parts of profile" (module 559506, `nn` first in `body_nitlyF`, 12px apart).
                    .children(
                        self.profile_fetch_warning(user.id)
                            .map(|warning| div().mb(px(12.)).child(warning)),
                    )
                    .child(names)
                    .when(self.profile_upsell_shown(), |this| {
                        this.child(div().mt(px(6.)).child(super::profile::upsell_card_for(
                            self.premium().is_subscriber(),
                            cx,
                        )))
                    })
                    .when_some(bio, |this, bio| {
                        this.children(
                            self.clamped_bio_with_opts(
                                user.id,
                                &bio,
                                strong,
                                &palette,
                                super::profile_other::ClampedBioOpts {
                                    hide_personal_info: self.streamer_hides_personal(),
                                    view_full_bio_disabled: false,
                                    close_popout: true,
                                    surface: None,
                                },
                                cx,
                            )
                            .map(|bio| div().mt(px(12.)).child(bio)),
                        )
                    })
                    .children(
                        self.game_collection(
                            "status-popout",
                            super::dm_profile::BreadcrumbSurface::Popout,
                            user.id,
                            &palette,
                            cx,
                        )
                        .map(|row| div().mt(px(12.)).child(row)),
                    )
                    // Module 646986 (`ni` in 993382's body, after the bio): the account's own activity cards, the
                    // Spotify track among them, as the user popout draws them.
                    .children(
                        self.live_activity_cards(
                            user.id,
                            super::live_activity::Surface::Popout,
                            strong,
                            subtle,
                            cx,
                        )
                        .into_iter()
                        .map(|card| div().mt(px(12.)).child(card)),
                    )
                    .children(
                        self.checkpoint_status_menu_card(&palette, themed, menu_bg, menu_border, cx)
                            .map(|card| div().mt(px(12.)).child(card)),
                    )
                    .child(div().mt(px(12.)).child(first))
                    .child(div().mt(px(12.)).child(second)),
            )
            .children(effect);

        let card = div()
            .id("status-popout")
            // Module 993382: `isHoveringOrFocusing` of the popout shows Copy Username.
            .group("status-popout")
            // The account popout opens with `animation: FADE` above its target (module 993382).
            .popout("status-popout", PopKind::Fade, PopSide::Top)
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                this.profile_effect_hover("status-popout", *inside, cx);
            }))
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .relative()
            .w(px(304.))
            .max_h((window.viewport_size().height - px(80. + height_cut)).max(px(164.)))
            .p(px(2.))
            .children(frame_back)
            .rounded(px(8.))
            .bg(linear_gradient(
                180.,
                linear_color_stop(palette.top, 0.),
                linear_color_stop(palette.bottom, 1.),
            ))
            .shadow(shadows)
            .children((!themed).then(|| super::settings::client_theme::surface_cover(8.)).flatten())
            .child(inner)
            .children(frame_front);

        // The card's bottom edge is 72px above the window's: the user panel sits under it.
        let layer = div()
            .id("status-popout-layer")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.press_outside(super::keyboard::Layer::StatusPopout, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| {
                    if this.press_outside(super::keyboard::Layer::StatusPopout, cx) {
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    this.press_outside(super::keyboard::Layer::StatusPopout, cx);
                }),
            )
            .child(if super::account_pill_in_rail().is_some() {
                div()
                    .absolute()
                    .right(px(12.))
                    .top(px(super::top_bar_height() + super::themed_rail_width() + 4.))
                    .bottom(px(8.))
                    .flex()
                    .flex_col()
                    .justify_start()
                    .child(card)
            } else {
                div()
                    .absolute()
                    .left(px(8.))
                    .top(px(8.))
                    .bottom(px(72.))
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(card)
            })
            .children(self.status_submenu(popout.submenu, cx));
        Some(deferred(layer).with_priority(1).into_any_element())
    }

    pub(super) fn custom_status_actions(
        &self,
        group: &'static str,
        palette: &super::dm_profile::Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let surface = palette.token("--background-surface-highest");
        let hover = palette.token("--background-mod-strong");
        div()
            .absolute()
            .right_0()
            .top(px(-18.))
            .flex()
            .rounded_full()
            .px(px(3.))
            .bg(surface)
            .opacity(0.)
            .group_hover(group, |style| style.opacity(1.))
            .hover(|style| style.opacity(1.))
            .children(
                [
                    ("edit-custom-status", "msg_edit", "Edit Status"),
                    ("clear-custom-status", "msg_trash", "Clear Status"),
                ]
                .map(|(id, glyph, label)| {
                    self.with_tip(
                        id,
                        super::tooltip::Tip::text(dc_intl::tr(label), super::tooltip::Side::Top),
                        div()
                            .id(id)
                            .size(px(20.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |style| style.bg(hover))
                            .child(icon(glyph, 12., "--interactive-icon-default"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if id == "clear-custom-status" {
                                    let patch = this.stores.set_custom_status(None, now_ms());
                                    this.patch_settings(patch);
                                    this.refresh_own_presence();
                                    cx.notify();
                                } else {
                                    this.profile = None;
                                    this.status_popout = None;
                                    this.open_custom_status(window, cx);
                                }
                                cx.stop_propagation();
                            })),
                        cx,
                    )
                }),
            )
    }

    /// The custom status bubble beside the avatar: the status as set, or the prompt that opens the modal.
    pub(super) fn status_bubble(
        &self,
        custom: Option<ResolvedCustomStatus>,
        prompt: &'static str,
        palette: &super::dm_profile::Palette,
        select: Option<(dc_state::Id, u32)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text_color = palette.token("--text-default");
        let muted = palette.token("--text-muted");
        let has_custom = custom.is_some();
        let opens = (!has_custom).then_some(prompt);
        let emoji_only = custom
            .as_ref()
            .is_some_and(|custom| custom.text.trim().is_empty());
        let emoji_el = custom.as_ref().and_then(|custom| {
            self.status_emoji(
                custom.emoji_id.as_deref(),
                custom.emoji_name.as_deref(),
                custom.animated,
                // `statusEmoji_rmCN9_`: 32px alone, 16px before the text.
                if emoji_only { 32. } else { 16. },
                cx,
            )
        });
        let content = match custom {
            Some(custom) => {
                if emoji_only {
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .children(emoji_el)
                        .into_any_element()
                } else {
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(text_color)
                        .children(emoji_el)
                        // `statusText_rmCN9_`: selectable (`.inner_rmCN9_{user-select:text}`).
                        .child(div().flex_1().min_w_0().cursor_text().child(
                            self.profile_wrapped_text(
                                select,
                                crate::inline::PROFILE_STATUS,
                                custom.text,
                                text_color.into(),
                                None,
                                cx,
                            ),
                        ))
                        .into_any_element()
                }
            }
            None => div()
                .px(px(12.))
                .py(px(8.))
                .child(super::profile::status_text(prompt, muted))
                .into_any_element(),
        };
        let actions = has_custom.then(|| {
            self.custom_status_actions("own-custom-status", palette, cx)
                .into_any_element()
        });
        self.status_bubble_shell(
            palette,
            super::full_profile::StatusBubbleShell {
                parity: None,
                probe_id: None,
                left: 103.,
                top: 96.,
                max_width: 181.,
                editable: true,
                group: "own-custom-status",
            },
            |inner_shell| {
                inner_shell
                    .id("status-bubble")
                    .when(!has_custom, |bubble| bubble.cursor_pointer())
                    .child(content)
                    .when(!has_custom, |bubble| {
                        bubble.on_click(cx.listener(move |this, _, window, cx| {
                            this.profile = None;
                            this.status_popout = None;
                            this.open_custom_status_with(opens, window, cx);
                            cx.stop_propagation();
                        }))
                    })
                    .into_any_element()
            },
            actions,
        )
    }

    /// The status list at the popout's side, with the durations of the status under the pointer.
    fn status_submenu(&self, open: Submenu, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = matches!(open, Submenu::Statuses | Submenu::Durations(_));
        if open == Submenu::Accounts {
            return Some(self.accounts_submenu(cx));
        }
        if open == Submenu::PluginStatusPresets {
            return Some(
                self.status_presets_submenu(menu_surface("--background-surface-higher"), cx),
            );
        }
        if !shown {
            return None;
        }
        let menu_bg = menu_surface("--background-surface-higher");
        let focus_active = self.stores.notification_quiet_mode();
        let row = |key: &'static str| {
            let focus = key == QUIET_MODE;
            let (label, shown_detail) = if focus {
                (
                    dc_intl::t("gJRnwK"),
                    Some(SharedString::from(focus_detail(
                        self.stores.focus_mode_until(),
                        now_ms(),
                    ))),
                )
            } else {
                let (label, detail) = status_label_and_detail(key);
                let detail = detail.filter(|_| {
                    !(key == "invisible"
                        && super::plugin_hooks::declutter::hides_invisible_warning())
                });
                (label, detail.map(SharedString::from))
            };
            let has_detail = shown_detail.is_some();
            let lit = open == Submenu::Durations(key);
            div()
                .id(SharedString::from(format!("set-status-submenu-{key}")))
                .min_h(px(36.))
                .py(px(if has_detail { 8. } else { 6. }))
                .px(px(10.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .when(lit, |this| this.bg(color("--interactive-background-hover")))
                .hover(|style| style.bg(color("--interactive-background-hover")))
                .child(
                    div()
                        .flex_none()
                        .child(if focus {
                            icon("pm_dnd_bell", 12., "--interactive-icon-default")
                        } else {
                            icon(status_menu_icon(key), 10., status_tint(key))
                        }),
                )
                .child(
                    // The text may shrink: the chevron keeps its place at the row's end on every row.
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-strong"))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(div().min_w_0().child(label))
                                .when(focus && focus_active, |this| {
                                    this.child(
                                        div()
                                            .flex_none()
                                            .rounded(px(4.))
                                            .px(px(4.))
                                            .bg(color("--status-positive"))
                                            .text_color(gpui::white())
                                            .text_size(px(10.))
                                            .line_height(px(14.))
                                            .font_weight(FontWeight(700.))
                                            .child(dc_intl::t("ApAu9f")),
                                    )
                                }),
                        )
                        .children(shown_detail.map(|detail| {
                            div()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight(400.))
                                .text_color(color("--text-muted"))
                                .child(detail)
                        })),
                )
                .when(key != "online", |this| {
                    this.child(
                        div()
                            .flex_none()
                            .child(icon("pm_chevron", 16., "--interactive-icon-default")),
                    )
                })
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && let Some(popout) = this.status_popout.as_mut() {
                        popout.submenu = if key == "online" {
                            Submenu::Statuses
                        } else {
                            Submenu::Durations(key)
                        };
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // Clicking any status row applies it immediately (Forever), matching official Discord;
                    // hovering opens the timed duration submenu beside it.
                    if focus {
                        this.toggle_focus_mode(cx);
                    } else {
                        this.choose_status(key, None, cx);
                    }
                    cx.stop_propagation();
                }))
        };
        let list = div()
            .id("status-menu")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .absolute()
            .left(px(STATUS_MENU_LEFT))
            .bottom(px(79.))
            .w(px(STATUS_MENU_WIDTH))
            .p(px(MENU_PADDING))
            .rounded(px(8.))
            .bg(menu_bg)
            .border_1()
            .border_color(color(super::settings::client_theme::menu_border()))
            .shadow(vec![super::shadow_high()])
            .flex()
            .flex_col()
            .child(row("online"))
            .child(div().my(px(8.)).h(px(1.)).bg(color("--border-subtle")))
            .child(row("idle"))
            .child(row("dnd"))
            .child(row("invisible"))
            .when(self.stores.settings_loaded(), |this| {
                this.child(div().my(px(8.)).h(px(1.)).bg(color("--border-subtle")))
                    .child(row(QUIET_MODE))
            });
        let durations = match open {
            Submenu::Durations(key) => Some(self.duration_submenu(key, menu_bg, cx)),
            _ => None,
        };
        Some(
            div()
                .absolute()
                .size_full()
                .child(list)
                .children(durations)
                .into_any_element(),
        )
    }

    fn duration_submenu(
        &self,
        key: &'static str,
        menu_bg: gpui::Rgba,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let choices = if key == QUIET_MODE {
            None
        } else {
            super::plugin_hooks::custom_status_timeouts::choices(&DURATIONS)
        };
        let standard = choices.is_none();
        // Anchor cleanly beside `#status-menu` above the user panel so "Forever" is never clipped
        // off the bottom edge of the window.
        let bottom: f32 = match key {
            "idle" => 115.,
            _ => 79.,
        };
        let menu = div()
            .id("status-durations")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .min_w(px(188.))
            .max_w(px(super::menu::FLEXIBLE_MAX_WIDTH))
            .p(px(MENU_PADDING))
            .rounded(px(8.))
            .bg(menu_bg)
            .border_1()
            .border_color(color(super::settings::client_theme::menu_border()))
            .shadow(vec![super::shadow_high()])
            .flex()
            .flex_col()
            .when_some(choices, |this, choices| {
                this.max_h(px(320.)).overflow_y_scroll().children(
                    choices.into_iter().enumerate().map(|(position, choice)| {
                        let duration = choice.duration_ms;
                        div()
                            .id(SharedString::from(format!(
                                "set-status-submenu-{key}--{position}"
                            )))
                            .h(px(34.))
                            .flex_none()
                            .px(px(8.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-strong"))
                            .hover(|style| style.bg(color("--interactive-background-hover")))
                            .child(div().min_w_0().truncate().child(choice.label))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.choose_status(key, duration, cx);
                                cx.stop_propagation();
                            }))
                    }),
                )
            })
            .when(standard, |this| {
                this.children(
                    DURATIONS
                        .iter()
                        .enumerate()
                        .map(|(position, (_, duration))| {
                            let duration = *duration;
                            div()
                                .id(SharedString::from(format!(
                                    "set-status-submenu-{key}--{position}"
                                )))
                                .h(px(34.))
                                .px(px(8.))
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .text_color(color("--text-strong"))
                                .hover(|style| style.bg(color("--interactive-background-hover")))
                                .child(div().min_w_0().truncate().child(duration_label(position)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if key == QUIET_MODE {
                                        this.choose_focus_mode(
                                            Some(expires_at(now_ms(), duration)),
                                            cx,
                                        );
                                    } else {
                                        this.choose_status(key, duration, cx);
                                    }
                                    cx.stop_propagation();
                                }))
                        },
                    ))
                },
            );
        // Include a 4px transparent left bridge so sliding the pointer from `#status-menu` into
        // `#status-durations` never hits the outside backdrop.
        div()
            .absolute()
            .left(px(STATUS_MENU_LEFT + STATUS_MENU_WIDTH))
            .bottom(px(bottom))
            .pl(px(DURATIONS_LEFT - (STATUS_MENU_LEFT + STATUS_MENU_WIDTH)))
            .child(menu)
            .into_any_element()
    }

    fn accounts_submenu(&self, cx: &mut Context<Self>) -> AnyElement {
        self.accounts_submenu_view(cx)
    }

    pub(super) fn custom_status_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.custom_status.as_ref()?;
        let user = self.stores.current_user.clone().unwrap_or_default();
        let avatar = self.images.get(&avatar_source(&user).0).cloned();
        let banner = self.banner_color(&user);
        let status = self.live_status().to_owned();
        let palette = self.profile_palette(user.id, None, false);
        let profile = self.fetched.get(&format!("profile:{}", user.id));
        let pronouns = profile
            .and_then(|body| body["user_profile"]["pronouns"].as_str())
            .filter(|text| !text.is_empty());
        let text = open.input.read(cx).text().to_owned();
        let emoji = open.emoji.clone();
        let hint = dc_intl::tr(open.prompt.unwrap_or(STATUS_HINT)).to_owned();
        let emoji_art = |size: f32, cx: &mut Context<Self>| {
            emoji.as_ref().and_then(|emoji| {
                let id = (emoji.id != 0).then(|| emoji.id.to_string());
                self.status_emoji(id.as_deref(), Some(&emoji.name), emoji.animated, size, cx)
            })
        };
        let bubble_emoji = emoji_art(if text.trim().is_empty() { 32. } else { 16. }, cx);
        let button_emoji = emoji_art(24., cx);
        let has_emoji = emoji.is_some();
        let showing_hint = text.is_empty() && !has_emoji;
        let preview = div().mt(px(8.)).flex().justify_center().child(
            div()
                .relative()
                .w(px(300.))
                .h(px(239.))
                .rounded(px(8.))
                .bg(palette.top)
                .border_1()
                .border_color(color("--border-subtle"))
                .child(
                    div()
                        .h(px(105.))
                        .rounded_t(px(8.))
                        .bg(banner)
                        .overflow_hidden()
                        .children(self.profile_banner_image(user.id).map(|picture| {
                            img(picture)
                                .size_full()
                                .rounded_t(px(7.))
                                .object_fit(gpui::ObjectFit::Cover)
                        }))
                        // Not in the pinned client: ViewIcons opens the picture (`plugin_hooks/view_icons.rs`).
                        .children(self.view_icons_banner(
                            "custom-status-banner",
                            user.id,
                            self.guild,
                            cx,
                        )),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(10.))
                        .top(px(55.))
                        .size(px(92.))
                        .rounded_full()
                        .bg(color("--background-surface-high"))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .relative()
                                .size(px(80.))
                                .rounded_full()
                                .children(
                                    avatar.map(|picture| img(picture).size(px(80.)).rounded_full()),
                                )
                                .child(status_dot_large(&status, "--background-surface-high")),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(105.))
                        .top(px(98.))
                        .max_w(px(181.))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(16.))
                        .bg(color("--background-surface-highest"))
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .when(showing_hint, |this| {
                            this.italic().text_color(color("--text-muted"))
                        })
                        .when(!showing_hint, |this| {
                            this.text_color(color("--text-default"))
                        })
                        .flex()
                        .items_start()
                        .gap(px(4.))
                        .children(bubble_emoji.map(|art| div().mt(px(1.)).flex_none().child(art)))
                        .child(div().min_w(px(0.)).child(if showing_hint {
                            hint
                        } else {
                            text.clone()
                        })),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(16.))
                        .top(px(151.))
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .h(px(24.))
                                .text_size(px(20.))
                                .line_height(px(24.))
                                .font_weight(FontWeight(600.))
                                .text_color(palette.token("--text-strong"))
                                .child(user.display_name().to_owned()),
                        )
                        .child(
                            div()
                                .max_w(px(268.))
                                .truncate()
                                .h(px(24.))
                                .text_size(px(14.))
                                .line_height(px(24.))
                                .text_color(palette.text)
                                .child(match pronouns {
                                    Some(pronouns) => format!("{} · {pronouns}", user.username),
                                    None => user.username.clone(),
                                }),
                        )
                        .child(
                            div()
                                .max_w(px(268.))
                                .flex()
                                .flex_wrap()
                                .gap(px(4.))
                                .children(
                                    user.tag
                                        .as_ref()
                                        .map(|tag| self.profile_server_tag_pill(tag, &palette)),
                                )
                                .children(self.badge_pill_in(
                                    "status-preview",
                                    user.id,
                                    None,
                                    &palette,
                                    cx,
                                )),
                        ),
                ),
        );
        let has_content = !text.is_empty() || has_emoji;
        let field = div()
            .mt(px(36.))
            .pb(px(20.))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(20.))
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(dc_intl::t("aG+Y45")),
            )
            // `inputContainer_5sqtjZ`: the emoji button (42 by 46, 4px of padding before it) and the clear button (40
            // by 46, 16px icon at 60%) sit over the field's 48px and 36px of padding.
            .child(
                div()
                    .relative()
                    .mt(px(4.))
                    .child(
                        div()
                            .min_h(px(47.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(color("--border-focus"))
                            .bg(color("--input-background-default"))
                            .pl(px(48.))
                            .pr(px(36.))
                            .py(px(11.5))
                            .flex()
                            .items_center()
                            .child(div().flex_1().min_w(px(0.)).child(open.input.clone())),
                    )
                    .child(
                        div()
                            .id("custom-status-emoji")
                            .absolute()
                            .top(px(0.))
                            .left(px(0.))
                            .h(px(46.))
                            .w(px(42.))
                            .pl(px(4.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .child(self.anchor_probe("custom-status-emoji"))
                            .child(match button_emoji {
                                Some(art) => art,
                                None => icon("pm_emoji", 24., "--interactive-text-default")
                                    .into_any_element(),
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                let anchor = this
                                    .tip_anchors
                                    .borrow()
                                    .get("custom-status-emoji")
                                    .copied();
                                if let Some(bounds) = anchor {
                                    this.open_picker(
                                        super::picker::Target::StatusEmoji,
                                        gpui::point(bounds.left(), bounds.top()),
                                        window,
                                        cx,
                                    );
                                }
                                cx.stop_propagation();
                            })),
                    )
                    .when(has_content, |this| {
                        this.child(
                            div()
                                .id("custom-status-clear-field")
                                .absolute()
                                .top(px(0.))
                                .right(px(0.))
                                .h(px(46.))
                                .w(px(40.))
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .opacity(0.6)
                                .hover(|style| style.opacity(1.))
                                .child(icon("circle_x_small", 16., "--interactive-text-default"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(open) = this.custom_status.as_mut() {
                                        open.emoji = None;
                                        open.input.update(cx, |editor, _| editor.set_text(""));
                                    }
                                    cx.notify();
                                    cx.stop_propagation();
                                })),
                        )
                    }),
            );
        let clear = open.clear;
        let trigger_label = open
            .custom_clear
            .as_ref()
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| clear_label(clear));
        let custom_clear_choices = super::plugin_hooks::custom_status_timeouts::choices(
            &ClearAfter::ALL
                .iter()
                .map(|c| {
                    (
                        match c {
                            ClearAfter::Today => "Today",
                            ClearAfter::Hours4 => "For 4 Hours",
                            ClearAfter::Hour1 => "For 1 Hour",
                            ClearAfter::Minutes30 => "For 30 Minutes",
                            ClearAfter::Never => "Don't clear",
                        },
                        c.millis(),
                    )
                })
                .collect::<Vec<_>>(),
        );
        let trigger = div()
            .id("custom-status-clear")
            .relative()
            .child(self.anchor_probe("custom-status-clear"))
            .h(px(40.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .text_size(px(16.))
            .line_height(px(20.))
            .font_weight(FontWeight(500.))
            .text_color(color("--text-strong"))
            .child(div().min_w_0().truncate().child(trigger_label))
            .child(icon("chevron_down", 16., "--interactive-icon-default"))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(open) = this.custom_status.as_mut() {
                    open.clear_open = !open.clear_open;
                }
                cx.notify();
                cx.stop_propagation();
            }))
            .when(open.clear_open, |this| {
                let trigger_bounds = self
                    .tip_anchors
                    .borrow()
                    .get("custom-status-clear")
                    .copied();
                this.child(
                    deferred(
                        anchored().child(
                            div()
                                .id("custom-status-clear-list")
                                .occlude()
                                .mt(px(-4.))
                                .w(px(260.))
                                .p(px(8.))
                                .rounded(px(8.))
                                .bg(color("--background-surface-higher"))
                                .border_1()
                                .border_color(color("--border-subtle"))
                                .shadow(vec![super::shadow_high()])
                                .on_click(|_, _, cx| cx.stop_propagation())
                                .on_mouse_down_out(cx.listener(
                                    move |this, event: &gpui::MouseDownEvent, _, cx| {
                                        if trigger_bounds
                                            .is_none_or(|b| !b.contains(&event.position))
                                            && let Some(open) = this.custom_status.as_mut()
                                        {
                                            open.clear_open = false;
                                            cx.notify();
                                        }
                                    },
                                ))
                                .when_some(custom_clear_choices, |this, choices| {
                                    this.max_h(px(260.)).overflow_y_scroll().children(
                                        choices.into_iter().enumerate().map(|(ix, choice)| {
                                            let ms = choice.duration_ms;
                                            let label = choice.label.clone();
                                            div()
                                                .id(SharedString::from(format!(
                                                    "clear-after-custom-{ix}"
                                                )))
                                                .h(px(32.))
                                                .flex_none()
                                                .px(px(8.))
                                                .rounded(px(4.))
                                                .flex()
                                                .items_center()
                                                .cursor_pointer()
                                                .text_size(px(14.))
                                                .line_height(px(18.))
                                                .font_weight(FontWeight(500.))
                                                .text_color(color("--interactive-text-default"))
                                                .hover(|style| {
                                                    style
                                                        .bg(color("--interactive-background-hover"))
                                                        .text_color(color("--text-strong"))
                                                })
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(choice.label),
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(open) = this.custom_status.as_mut()
                                                    {
                                                        open.custom_clear =
                                                            Some((ms, label.clone()));
                                                        open.clear_open = false;
                                                    }
                                                    cx.notify();
                                                    cx.stop_propagation();
                                                }))
                                        }),
                                    )
                                })
                                .when(
                                    super::plugin_hooks::custom_status_timeouts::choices(&DURATIONS)
                                        .is_none(),
                                    |this| {
                                        this.children(ClearAfter::ALL.iter().map(|choice| {
                                            let choice = *choice;
                                            div()
                                                .id(SharedString::from(format!(
                                                    "clear-after-{choice:?}"
                                                )))
                                                .h(px(32.))
                                                .px(px(8.))
                                                .rounded(px(4.))
                                                .flex()
                                                .items_center()
                                                .cursor_pointer()
                                                .text_size(px(14.))
                                                .line_height(px(18.))
                                                .font_weight(FontWeight(500.))
                                                .text_color(color("--interactive-text-default"))
                                                .hover(|style| {
                                                    style
                                                        .bg(color("--interactive-background-hover"))
                                                        .text_color(color("--text-strong"))
                                                })
                                                .child(clear_option(choice))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(open) = this.custom_status.as_mut()
                                                    {
                                                        open.clear = choice;
                                                        open.custom_clear = None;
                                                        open.clear_open = false;
                                                    }
                                                    cx.notify();
                                                    cx.stop_propagation();
                                                }))
                                        }))
                                    },
                                ),
                        ),
                    )
                    .with_priority(5),
                )
            })
            .into_any_element();
        let mut buttons = vec![modal::button(
            "custom-status-save",
            dc_intl::tr("Save"),
            Tone::Primary,
            |this, _, cx| {
                this.save_custom_status(cx);
            },
        )];
        if super::plugin_hooks::status_presets_on() {
            buttons.insert(
                0,
                modal::button(
                    "custom-status-keep",
                    "Keep",
                    Tone::Secondary,
                    |this, _, cx| {
                        this.keep_status_preset(cx);
                    },
                ),
            );
        }
        let spec = modal::Spec {
            id: "custom-status",
            title: dc_intl::tr("Set your status").into(),
            subtitle: None,
            body: Some(div().child(preview).child(field).into_any_element()),
            buttons,
            close: Box::new(|this, _, _| this.custom_status = None),
        };
        // Opened from the profile editor's card it stacks on the editor (`stackingBehavior: "stack"`).
        Some(if self.profile_editor.is_some() {
            modal::render_with_input_over_layers(spec, trigger, cx)
        } else {
            modal::render_with_input(spec, trigger, cx)
        })
    }
}

/// The status icons of the profile's status row and the picker (module 993382) are module 935154's, in its raw colours,
/// which a colour theme does not mix.
fn status_tint(status: &str) -> &'static str {
    match status {
        "dnd" => "--red-new-46",
        "idle" => "--yellow-new-30",
        "invisible" | "offline" => "--neutral-34",
        _ => "--green-new-38",
    }
}

/// `menu_M3qk4j` of the status picker (`popouts/profile-status-durations`, `menus/status-menu`):
/// left 296, width 300; durations submenu sits 4px to its right (600) with a transparent hover bridge
/// so it never overlaps the parent menu's right border.
pub(in crate::ui) const STATUS_MENU_LEFT: f32 = 296.;
const STATUS_MENU_WIDTH: f32 = 300.;
const DURATIONS_LEFT: f32 = STATUS_MENU_LEFT + STATUS_MENU_WIDTH + 4.;
/// `scroller_M3qk4j`: 8px inside the 1px border.
const MENU_PADDING: f32 = 8.;

fn status_menu_icon(status: &str) -> &'static str {
    // Not in the pinned client: ColorSighted draws every status as the plain disk (`plugin_hooks.rs`).
    if super::plugin_hooks::color_sighted() {
        return "status_menu_online";
    }
    match status {
        "dnd" => "status_menu_dnd",
        "idle" => "status_menu_idle",
        "invisible" => "status_menu_offline",
        _ => "status_menu_online",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    fn emoji(id: u64, name: &str) -> StatusEmoji {
        StatusEmoji {
            id,
            name: name.to_owned(),
            animated: false,
        }
    }

    #[test]
    fn the_status_menu_rows_start_where_the_capture_has_them() {
        // `item_M3qk4j` at x 305 (296 + 1px border + 8px padding); durations submenu sits strictly
        // to the right of `#status-menu` without overlapping its right border.
        assert_eq!(STATUS_MENU_LEFT + 1. + MENU_PADDING, 305.);
        const { assert!(DURATIONS_LEFT > STATUS_MENU_LEFT + STATUS_MENU_WIDTH) };
    }

    #[test]
    fn presence_status_keeps_the_emoji_when_text_is_added() {
        use serde_json::json;
        let emoji = json!({"id": "77", "name": "party", "animated": true});
        let alone = super::custom_status_from_activity(&json!({"emoji": emoji})).unwrap();
        let with_text =
            super::custom_status_from_activity(&json!({"state": " busy ", "emoji": emoji}))
                .unwrap();
        assert_eq!(with_text.text, "busy");
        assert_eq!(with_text.emoji_id, alone.emoji_id);
        assert_eq!(with_text.emoji_name, alone.emoji_name);
        assert!(with_text.animated);
        assert!(super::custom_status_from_activity(&json!({"state": "  "})).is_none());
    }

    #[test]
    fn nothing_to_keep_clears_the_custom_status() {
        assert_eq!(custom_status_to_save(String::new(), None, 5), None);
        let text_only = custom_status_to_save("busy".into(), None, 5).expect("text");
        assert_eq!((text_only.emoji_id, text_only.emoji_name.as_str()), (0, ""));
        // An emoji alone is a status, as the official modal keeps it.
        let emoji_only =
            custom_status_to_save(String::new(), Some(&emoji(0, "\u{1f600}")), 0).expect("emoji");
        assert_eq!(emoji_only.emoji_name, "\u{1f600}");
        let custom =
            custom_status_to_save("hi".into(), Some(&emoji(77, "party")), 9).expect("custom");
        assert_eq!(
            (
                custom.emoji_id,
                custom.emoji_name.as_str(),
                custom.expires_at_ms
            ),
            (77, "party", 9)
        );
    }

    /// The write goes to the official endpoint with the official body, and what it carries reads back as the
    /// status that was saved.
    #[test]
    fn the_status_is_written_to_the_proto_settings_endpoint() {
        assert_eq!(SETTINGS_PROTO_ROUTE, "/users/@me/settings-proto/1");
        let custom = custom_status_to_save(
            "hit a high score".into(),
            Some(&emoji(0, "\u{1f3ae}")),
            1_000,
        )
        .expect("status");
        let (patch, _) = dc_proto::settings::set_custom_status(&[], Some(&custom), 42);
        let body = settings_proto_body(&patch);
        assert_eq!(body, json!({"settings": patch}));
        assert_eq!(body.as_object().map(|map| map.len()), Some(1));
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(body["settings"].as_str().expect("base64"))
            .expect("base64 decodes");
        let read = dc_proto::settings::read_status(&bytes).expect("status message");
        assert_eq!(read.custom, Some(custom));
    }

    #[test]
    fn a_duration_lapses_after_its_length_and_forever_never() {
        assert_eq!(expires_at(1_000, Some(15 * MINUTE)), 1_000 + 900_000);
        assert_eq!(expires_at(1_000, None), 0);
        // The ids of the official menu name these lengths in milliseconds.
        let lengths: Vec<Option<u64>> = DURATIONS.iter().map(|(_, length)| *length).collect();
        assert_eq!(
            lengths,
            [
                Some(900_000),
                Some(3_600_000),
                Some(28_800_000),
                Some(86_400_000),
                Some(259_200_000),
                None
            ]
        );
    }

    #[test]
    fn the_clear_choice_follows_the_status_already_set() {
        let now = 1_000_000;
        assert_eq!(ClearAfter::from_expiry(0, now, false), ClearAfter::Never);
        assert_eq!(
            ClearAfter::from_expiry(now + 10, now, false),
            ClearAfter::Today
        );
        assert_eq!(
            ClearAfter::from_expiry(now + 20 * MINUTE, now, true),
            ClearAfter::Minutes30
        );
        assert_eq!(
            ClearAfter::from_expiry(now + 50 * MINUTE, now, true),
            ClearAfter::Hour1
        );
        assert_eq!(
            ClearAfter::from_expiry(now + 3 * HOUR, now, true),
            ClearAfter::Hours4
        );
        assert_eq!(
            ClearAfter::from_expiry(now + 6 * HOUR, now, true),
            ClearAfter::Today
        );
    }

    #[test]
    fn the_clear_options_read_like_the_dropdown() {
        assert_eq!(clear_option(ClearAfter::Never), "Don't clear");
        assert!(clear_option(ClearAfter::Today).starts_with("24 hours ("));
        assert!(clear_option(ClearAfter::Minutes30).starts_with("30 minutes ("));
        assert!(clear_option(ClearAfter::Hour1).starts_with("1 hour ("));
        assert_eq!(clear_label(ClearAfter::Never), "Don't clear");
    }

    #[test]
    fn status_popout_defaults_prompt_and_orbs_label_prefers_live_balances() {
        let popout = StatusPopout::default();
        assert_eq!(popout.submenu, Submenu::None);
        assert!(!popout.prompt.is_empty());

        assert_eq!(format_orbs_label(Some(1450), 900, Some(300)), "1450 Orbs");
        assert_eq!(format_orbs_label(Some(0), 850, None), "850 Orbs");
        assert_eq!(format_orbs_label(None, 900, Some(300)), "900 Orbs");
        assert_eq!(format_orbs_label(None, 0, Some(300)), "300 Orbs");
        assert_eq!(format_orbs_label(None, 0, Some(-5)), "0 Orbs");
        assert_eq!(format_orbs_label(None, 0, None), "0 Orbs");
    }

    #[test]
    fn focus_mode_only_shows_an_end_time_until_it_expires() {
        let now = 1_797_060_000_000;
        let description = dc_intl::t("Br1q+x");
        for until in [None, Some(0), Some(now - 1), Some(now)] {
            assert_eq!(focus_detail(until, now), description);
        }
        let end = expires_at(now, DURATIONS[0].1);
        let detail = focus_detail(Some(end), now);
        let time = super::super::timestamps::intl_format(end as i64, "Mdjm");
        assert!(!time.is_empty());
        assert!(detail.contains(&time), "{detail}");
        assert!(!detail.contains("endTime"));
    }

    #[cfg(feature = "capture")]
    #[test]
    fn account_focus_mode_recovers_from_rejected_writes_and_ignores_late_replies() {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(|| {
                let mut app = gpui::TestAppContext::single();
                let (requests, mut queue) = crate::net::request_channel();
                let (updates, _) = tokio::sync::mpsc::unbounded_channel();
                let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
                root.update(cx, |root, cx| {
                    let ready = |id: u64| {
                        let (status, _) = dc_proto::settings::set_status(&[], "invisible", 0, 1);
                        json!({"user":{"id":id.to_string(),"username":"fixture"},"user_settings_proto":status})
                    };
                    let reply = |serial, ok: bool| crate::net::Update::Fetched {
                        key: format!("focus-mode:{serial}"), body: json!({"ok":ok})
                    };
                    root.toggle_focus_mode(cx);
                    assert!(root.focus_mode.pending.is_none());
                    root.stores.dispatch("READY", &ready(1));
                    let end = expires_at(now_ms(), DURATIONS[1].1);
                    root.choose_focus_mode(Some(end), cx);
                    assert!(root.focus_mode.active);
                    assert!(root.focus_mode.timer.is_some());
                    assert_eq!(root.stores.status, "invisible");
                    assert_eq!(root.notification_switch_value("focus_mode"), Some(true));
                    if std::env::var_os("GRAVECORD_NO_SETTINGS_WRITE").is_some() {
                        assert!(root.focus_mode.pending.is_none());
                        root.toggle_focus_mode(cx);
                        assert!(!root.focus_mode.active);
                        assert!(root.focus_mode.timer.is_none());
                        return;
                    }
                    let first = root.focus_mode.serial;
                    assert!(!root.can_change_focus_mode());
                    root.toggle_focus_mode(cx);
                    assert_eq!(root.focus_mode.serial, first);
                    let patch = std::iter::from_fn(|| queue.try_recv())
                        .find_map(|request| match request {
                            Request::Rest { key: Some(key), method, route, body: Some(body) }
                                if key == format!("focus-mode:{first}") => {
                                    assert_eq!(route, SETTINGS_PROTO_ROUTE);
                                    assert_eq!(method, reqwest::Method::PATCH);
                                    Some(dc_proto::settings::decode(body["settings"].as_str().unwrap()))
                                }
                            _ => None,
                        }).expect("account notification patch");
                    assert_eq!(dc_proto::settings::focus_mode_until(&patch), Some(end));
                    assert!(dc_proto::settings::read_status(&patch).is_none());
                    root.apply_update(reply(first, false), cx);
                    assert!(root.can_change_focus_mode());
                    assert!(root.focus_mode.timer.is_none());
                    assert!(!root.stores.notification_quiet_mode());
                    assert!(root.app_toast.take().is_some_and(|toast| toast.critical));
                    root.toggle_focus_mode(cx);
                    let second = root.focus_mode.serial;
                    root.apply_update(reply(first, false), cx);
                    assert_eq!(root.stores.focus_mode_until(), Some(0));
                    assert!(root.focus_mode.pending.is_some());
                    root.apply_update(reply(second, true), cx);
                    assert!(root.can_change_focus_mode());
                    assert!(root.stores.notification_quiet_mode());
                    assert_eq!(root.stores.status, "invisible");

                    root.toggle_focus_mode(cx);
                    let third = root.focus_mode.serial;
                    assert_eq!(root.stores.focus_mode_until(), None);
                    root.stores.dispatch("READY", &ready(2));
                    root.refresh_focus_mode(cx);
                    root.apply_update(reply(third, false), cx);
                    assert_eq!(root.stores.focus_mode_until(), None);
                    assert!(root.can_change_focus_mode());
                    assert_eq!(root.stores.status, "invisible");
                });
                cx.run_until_parked();
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[cfg(feature = "capture")]
    #[gpui::test]
    fn status_menu_and_duration_rows_receive_clicks_without_outside_dismissal(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{Modifiers, Render, size};
        struct Harness {
            chosen: Vec<(&'static str, Option<u64>)>,
            dismissed: usize,
        }
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let dnd_row = div()
                    .id("set-status-submenu-dnd")
                    .min_h(px(36.))
                    .py(px(8.))
                    .px(px(10.))
                    .child("Do Not Disturb")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chosen.push(("dnd", None));
                        cx.stop_propagation();
                    }));
                let list = div()
                    .id("status-menu")
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .absolute()
                    .left(px(STATUS_MENU_LEFT))
                    .bottom(px(79.))
                    .w(px(STATUS_MENU_WIDTH))
                    .p(px(MENU_PADDING))
                    .flex()
                    .flex_col()
                    .child(dnd_row);
                let forever = div()
                    .id("set-status-submenu-dnd--5")
                    .h(px(34.))
                    .px(px(8.))
                    .child("Forever")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chosen.push(("dnd", Some(15 * MINUTE)));
                        cx.stop_propagation();
                    }));
                let durations = div()
                    .absolute()
                    .left(px(STATUS_MENU_LEFT + STATUS_MENU_WIDTH))
                    .bottom(px(79.))
                    .pl(px(DURATIONS_LEFT - (STATUS_MENU_LEFT + STATUS_MENU_WIDTH)))
                    .child(
                        div()
                            .id("status-durations")
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .w(px(188.))
                            .p(px(MENU_PADDING))
                            .flex()
                            .flex_col()
                            .child(forever),
                    );
                div().size_full().child(
                    deferred(
                        div()
                            .id("status-popout-layer")
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.dismissed += 1;
                                    cx.stop_propagation();
                                }),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .size_full()
                                    .child(list)
                                    .child(durations),
                            ),
                    )
                    .with_priority(1),
                )
            }
        }
        let window = cx.open_window(size(px(1000.), px(720.)), |_, _| Harness {
            chosen: Vec::new(),
            dismissed: 0,
        });
        let view = window.entity(cx).unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        // Click "Do Not Disturb" inside `#status-menu` (x: 296..596, bottom: 79).
        vcx.simulate_click(point(px(350.), px(720. - 79. - 24.)), Modifiers::default());
        // Click "Forever" inside `#status-durations` (x: 600..788, bottom: 79).
        vcx.simulate_click(point(px(640.), px(720. - 79. - 24.)), Modifiers::default());
        assert_eq!(
            view.read_with(&vcx, |h, _| (h.chosen.clone(), h.dismissed)),
            (vec![("dnd", None), ("dnd", Some(15 * MINUTE))], 0)
        );
        // Clicking outside dismisses the popout layer.
        vcx.simulate_click(point(px(50.), px(50.)), Modifiers::default());
        assert_eq!(view.read_with(&vcx, |h, _| h.dismissed), 1);
    }
}

#[cfg(all(test, feature = "capture"))]
mod status_bubble_tests {
    use super::Root;
    use crate::inline::{PROFILE_POPOUT, PROFILE_STATUS, profile_block};
    use crate::net::request_channel;
    use dc_proto::settings::CustomStatus;
    use gpui::{Bounds, point, px};
    use serde_json::json;

    const ME: u64 = 1;

    fn run_on_big_stack(f: impl FnOnce(&mut gpui::TestAppContext) + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(move || f(&mut gpui::TestAppContext::single()))
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn status_menu_bubble_paint_order_and_dot_offsets_hide_circle_behind_text() {
        run_on_big_stack(|app| {
            super::super::motion::force_reduced(Some(true));
            super::super::motion::freeze(Some(0.));
            let (requests, _queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            root.update(cx, |root, cx| {
                let custom = CustomStatus {
                    text: "Nitrous".to_owned(),
                    emoji_id: 0,
                    emoji_name: String::new(),
                    expires_at_ms: 0,
                };
                let (status_proto, _) =
                    dc_proto::settings::set_custom_status(&[], Some(&custom), 0);
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": ME.to_string(), "username": "me", "global_name": "Me"},
                        "user_settings_proto": status_proto,
                        "guilds": [],
                        "private_channels": [],
                    }),
                );
                assert_eq!(
                    root.resolve_custom_status(ME).map(|s| s.text),
                    Some("Nitrous".to_owned())
                );
                let anchor = Bounds::new(point(px(300.), px(200.)), gpui::size(px(40.), px(40.)));
                root.open_profile(ME, anchor, false, cx);
                cx.notify();
            });
            cx.run_until_parked();
            // Reduced motion still fades in for 80 ms after a 10 ms delay.
            super::super::motion::freeze(Some(200.));
            root.update(cx, |root, cx| {
                root.fetched.insert(
                    format!("profile:{ME}"),
                    json!({"premium_type": 2, "user_profile": {"theme_colors": [0, 0]}}),
                );
                cx.notify();
            });
            cx.run_until_parked();
            let text_bounds = root.read_with(cx, |root, _| {
                root.selection
                    .borrow()
                    .drawn_bounds(profile_block(ME, PROFILE_POPOUT, PROFILE_STATUS))
                    .expect("self profile popout status text drawn")
            });
            let (quads, scale) =
                cx.update(|window, _| (window.painted_quads(), window.scale_factor()));
            super::super::full_profile::assert_status_bubble_quads(
                &quads,
                scale,
                text_bounds,
            );
        });
    }
}
