//! VoiceChannelLog (`src/equicordplugins/voiceChannelLog`, GPL-3.0-or-later): writes down who joins, leaves and moves,
//! server mutes, cameras, streams, activities and soundboard sounds of the call this account is in, until the app
//! closes, and shows them in a dialog from the title bar and from a voice channel's menu.

use dc_state::local_time::ToLocal as _;
use super::super::emoji_popout::Kind as Emoji;
use super::super::tooltip::{Body, Side, Tip};
use super::super::{Root, avatar_source, color, icon, modal};
use crate::plugins::State;
use crate::plugins::voice_channel_log::{
    EventKind, LogEntry, LogFilters, Mine, VoiceStateSnapshot, append, describe, elapsed,
};
use dc_state::Id;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, img, prelude::*, px,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;

const ID: &str = "VoiceChannelLog";

#[derive(Default)]
struct LogState {
    by_channel: HashMap<Id, Vec<LogEntry>>,
    mine: Mine,
    /// The channel whose list is open.
    modal_channel: Option<Id>,
}

thread_local! {
    static STATE: RefCell<LogState> = RefCell::new(LogState::default());
}

pub(super) fn is_open() -> bool {
    STATE.with_borrow(|state| state.modal_channel.is_some())
}

fn read_in(state: &State) -> Option<(LogFilters, String, f32)> {
    if !state.is_on(ID) {
        return None;
    }
    let filters = LogFilters {
        join_leave: state.value(ID, "logJoinLeave") != Value::Bool(false),
        soundboard: state.value(ID, "logSoundboard") != Value::Bool(false),
        mute_deafen: state.value(ID, "logMuteDeafen") != Value::Bool(false),
        video: state.value(ID, "logVideo") != Value::Bool(false),
        stream: state.value(ID, "logStream") != Value::Bool(false),
        activity: state.value(ID, "logActivity") != Value::Bool(false),
        ignore_blocked: state.value(ID, "ignoreBlockedUsers") == Value::Bool(true),
    };
    let file_type = state
        .value(ID, "soundboardFileType")
        .as_str()
        .unwrap_or(".ogg")
        .to_owned();
    let volume = state
        .value(ID, "soundboardVolume")
        .as_f64()
        .unwrap_or(0.5)
        .clamp(0.0, 1.0) as f32;
    Some((filters, file_type, volume))
}

pub(in crate::ui) fn on() -> bool {
    crate::plugin_on!("VoiceChannelLog")
}

fn settings() -> Option<(LogFilters, String, f32)> {
    if !on() {
        return None;
    }
    crate::plugins::with(read_in)
}

pub(in crate::ui) fn close_modal() -> bool {
    STATE.with(|c| c.borrow_mut().modal_channel.take().is_some())
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

fn local(ms: i64) -> chrono::DateTime<chrono::Local> {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_local()
}

fn id_of(value: &Value) -> Option<Id> {
    value.as_str()?.parse().ok()
}

fn snapshot_from_json(data: &Value) -> Option<VoiceStateSnapshot> {
    let flag = |key: &str| data[key].as_bool().unwrap_or(false);
    Some(VoiceStateSnapshot {
        user_id: id_of(&data["user_id"])?,
        channel_id: id_of(&data["channel_id"]),
        server_mute: flag("mute"),
        server_deaf: flag("deaf"),
        self_video: flag("self_video"),
        self_stream: flag("self_stream"),
    })
}

/// The event's icon and the colour of its kind (`iconMap`, `colorMap`).
fn event_icon(kind: EventKind) -> (&'static str, &'static str) {
    match kind {
        EventKind::Join => ("plugin_vcl_join", "--status-positive"),
        EventKind::Leave => ("plugin_vcl_leave", "--status-danger"),
        EventKind::MovedAway | EventKind::MovedHere => ("plugin_vcl_join", "--status-warning"),
        EventKind::ServerMute(_) => ("plugin_vcl_mute", "--status-danger"),
        EventKind::ServerDeafen(_) => ("plugin_vcl_deafen", "--status-danger"),
        EventKind::Video(_) => ("plugin_vcl_video", "--status-positive"),
        EventKind::Stream(_) => ("plugin_vcl_stream", "--text-brand"),
        EventKind::Activity(_) => ("plugin_vcl_activity", "--text-brand"),
        EventKind::Soundboard => ("plugin_vcl_soundboard", "--text-brand"),
    }
}

/// Writes `entry` down for `channel`.
fn write(channel: Id, entry: LogEntry) {
    STATE.with_borrow_mut(|state| {
        append(state.by_channel.entry(channel).or_default(), entry);
    });
}

impl Root {
    /// Follows the call this account is in and the plugin's switch (`VOICE_CHANNEL_SELECT`, `start`, `stop`).
    pub(in crate::ui) fn voice_channel_log_observe(&self) {
        let channel = on()
            .then(|| self.call.as_ref().map(|call| call.channel))
            .flatten();
        self.voice_channel_log_select(channel);
    }

    fn voice_channel_log_select(&self, channel: Option<Id>) {
        if STATE.with_borrow(|state| state.mine.channel == channel) {
            return;
        }
        let Some((filters, _, _)) = settings() else {
            STATE.with_borrow_mut(|state| state.mine = Mine::default());
            return;
        };
        let now = now_ms();
        let event = STATE.with_borrow_mut(|state| state.mine.select(channel, now));
        if let Some((channel, kind)) = event
            && filters.allows(kind)
            && let Some(me) = self.stores.current_user.as_ref()
        {
            write(channel, LogEntry::new(now, me.id, kind));
        }
    }

    pub(in crate::ui) fn open_voice_channel_log(&mut self, channel_id: Id, cx: &mut Context<Self>) {
        STATE.with_borrow_mut(|state| state.modal_channel = Some(channel_id));
        cx.notify();
    }

    pub(in crate::ui) fn voice_channel_log_snapshot_from_store(
        &self,
        user: Id,
    ) -> Option<VoiceStateSnapshot> {
        let state = self
            .stores
            .voice_states
            .values()
            .find_map(|list| list.iter().find(|s| s.user_id == user))?;
        Some(VoiceStateSnapshot {
            user_id: state.user_id,
            channel_id: Some(state.channel_id),
            server_mute: state.mute,
            server_deaf: state.deaf,
            self_video: state.self_video,
            self_stream: state.self_stream,
        })
    }

    pub(in crate::ui) fn voice_channel_log_on_voice_state(
        &self,
        data: &Value,
        before: Option<VoiceStateSnapshot>,
    ) {
        let Some((filters, _, _)) = settings() else {
            return;
        };
        self.voice_channel_log_observe();
        let Some(after) = snapshot_from_json(data) else {
            return;
        };
        let user = after.user_id;
        if self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|me| me.id == user)
            || (filters.ignore_blocked && self.is_blocked(user))
        {
            return;
        }
        let now = now_ms();
        let events =
            STATE.with_borrow(|state| state.mine.voice_state(before.as_ref(), &after, now));
        for (channel, kind) in events {
            if filters.allows(kind) {
                write(channel, LogEntry::new(now, user, kind));
            }
        }
    }

    pub(in crate::ui) fn voice_channel_log_on_activity(
        &self,
        instance: &super::super::activity_launch::Instance,
    ) {
        let Some((filters, _, _)) = settings() else {
            return;
        };
        let Some(channel) = instance
            .channel_id
            .as_deref()
            .and_then(|id| id.parse::<Id>().ok())
            .filter(|_| filters.activity)
        else {
            return;
        };
        self.voice_channel_log_observe();
        let app = &instance.application_id;
        let events = STATE.with_borrow_mut(|state| {
            state
                .mine
                .activity(channel, app, &instance.people(), |user| {
                    filters.ignore_blocked && self.is_blocked(user)
                })
        });
        let now = now_ms();
        for (user, kind) in events {
            let mut entry = LogEntry::new(now, user, kind);
            entry.app = Some(app.clone());
            write(channel, entry);
        }
    }

    pub(in crate::ui) fn voice_channel_log_on_effect(&self, data: &Value) {
        let Some((filters, _, _)) = settings() else {
            return;
        };
        let (Some(channel), Some(user)) = (id_of(&data["channel_id"]), id_of(&data["user_id"]))
        else {
            return;
        };
        let Some(sound) = data["sound_id"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| data["sound_id"].as_u64().map(|n| n.to_string()))
        else {
            return;
        };
        self.voice_channel_log_observe();
        if !filters.allows(EventKind::Soundboard)
            || STATE.with_borrow(|state| state.mine.channel != Some(channel))
            || (filters.ignore_blocked && self.is_blocked(user))
        {
            return;
        }
        let mut entry = LogEntry::new(now_ms(), user, EventKind::Soundboard);
        entry.sound = Some(sound);
        entry.emoji = data["emoji"]["name"]
            .as_str()
            .map(|name| (id_of(&data["emoji"]["id"]), name.to_owned()));
        write(channel, entry);
    }

    /// The title bar's button while in a call (`OpenLogsButton`).
    pub(in crate::ui) fn voice_channel_log_button(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !on() {
            return None;
        }
        let channel = self.call.as_ref()?.channel;
        let button = div()
            .id("voice-channel-log-button")
            .size(px(24.))
            .mr(px(12.))
            .rounded(px(6.))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .hover(|style| style.bg(color("--background-mod-normal")))
            .child(icon("plugin_vcl_logs", 18., "--icon-muted"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tip = None;
                this.open_voice_channel_log(channel, cx);
            }));
        Some(
            self.with_tip(
                "voice-channel-log-tip",
                Tip::text(dc_intl::tr("Voice Channel Logs"), Side::Bottom),
                button,
                cx,
            )
            .into_any_element(),
        )
    }

    pub(in crate::ui) fn voice_channel_log_dialog(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let channel_id = STATE.with(|c| c.borrow().modal_channel)?;
        let (entries, since) = STATE.with_borrow(|state| {
            (
                state
                    .by_channel
                    .get(&channel_id)
                    .cloned()
                    .unwrap_or_default(),
                state.mine.since_ms,
            )
        });
        let place = self
            .stores
            .guilds
            .iter()
            .find_map(|guild| {
                let channel = guild.channels.iter().find(|c| c.id == channel_id)?;
                Some((Some(guild.id), channel.name.clone()))
            })
            .or_else(|| {
                let dm = self
                    .stores
                    .private_channels
                    .iter()
                    .find(|c| c.id == channel_id)?;
                Some((None, self.private_channel_name(dm)))
            });
        let (guild, name) = place.unwrap_or_default();
        let mut day = String::new();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, entry) in entries.iter().enumerate() {
            let time = local(entry.timestamp_ms);
            let date = time.format("%a %b %d %Y").to_string();
            if date != day {
                rows.push(date_line(&date));
                day = date;
            }
            rows.push(self.voice_channel_log_row(
                ix,
                entry,
                time.format("%-I:%M %p").to_string(),
                since,
                guild,
                cx,
            ));
        }
        let body = if rows.is_empty() {
            div()
                .py(px(48.))
                .px(px(32.))
                .flex()
                .justify_center()
                .text_size(px(14.))
                .text_color(color("--text-muted"))
                .child(dc_intl::tr("No logs to display."))
        } else {
            div().py(px(8.)).flex().flex_col().children(rows)
        };
        let spec = modal::Spec {
            id: "voice-channel-log",
            title: dc_intl::msg!("plugin.voice-channel-log.title", name = name).into(),
            subtitle: None,
            body: Some(body.into_any_element()),
            buttons: vec![modal::button(
                "voice-channel-log-clear",
                dc_intl::tr("Clear logs"),
                modal::Tone::Critical,
                move |_, _, cx| {
                    STATE.with_borrow_mut(|state| state.by_channel.remove(&channel_id));
                    cx.notify();
                },
            )],
            close: Box::new(|_: &mut Root, _, cx| {
                close_modal();
                cx.notify();
            }),
        };
        Some(modal::render_large(spec, cx))
    }

    /// `VoiceChannelLogEntryComponent`.
    fn voice_channel_log_row(
        &self,
        ix: usize,
        entry: &LogEntry,
        time: String,
        since: Option<i64>,
        guild: Option<Id>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let user = entry.user_id;
        let known = self.stores.users.get(&user);
        let name = known.map_or_else(|| dc_intl::t("yWkgeO").to_owned(), |user| user.display_name().to_owned());
        let picture = guild
            .and_then(|guild| self.stores.members.get(guild, user)?.avatar_url(guild))
            .map(|url| (format!("vcl-avatar:{url}"), url))
            .or_else(|| known.map(avatar_source));
        let picture = picture.and_then(|(key, url)| {
            let here = self.images.get(&key).cloned();
            if here.is_none() {
                self.want_image(key, url, cx);
            }
            here
        });
        let app = entry
            .app
            .as_ref()
            .and_then(|app| self.activities.names.get(app).cloned())
            .unwrap_or_else(|| dc_intl::tr("Unknown activity").to_owned());
        let text = describe(entry.kind, &app);
        let avatar = div()
            .id(SharedString::from(format!("vcl-avatar-{ix}")))
            .size(px(32.))
            .flex_none()
            .rounded_full()
            .cursor_pointer()
            .hover(|style| style.opacity(0.8))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.tip = None;
                close_modal();
                this.open_full_profile(user, window, cx);
            }))
            .map(|avatar| match picture {
                Some(picture) => avatar.child(img(picture).size(px(32.)).rounded_full()),
                None => avatar.bg(color("--background-mod-normal")),
            });
        let (event, tint) = event_icon(entry.kind);
        let mut actions: Vec<AnyElement> = Vec::new();
        if let Some(sound) = entry.sound.clone() {
            let saved = sound.clone();
            actions.push(self.voice_channel_log_action(
                format!("vcl-play-{ix}"),
                dc_intl::tr("Play sound"),
                "plugin_vcl_play",
                move |this, _| {
                    let volume = settings().map_or(0.5, |(_, _, volume)| f64::from(volume));
                    this.soundboard_play(&sound, volume, None, 1.);
                },
                cx,
            ));
            actions.push(self.voice_channel_log_action(
                format!("vcl-save-{ix}"),
                dc_intl::tr("Save sound"),
                "plugin_vcl_save",
                move |this, cx| {
                    let kind = settings().map_or_else(|| ".ogg".to_owned(), |(_, kind, _)| kind);
                    this.download_sound_as(&saved, Some(format!("{saved}{kind}")), cx);
                },
                cx,
            ));
        }
        if let Some(app) = entry.app.as_ref().and_then(|app| app.parse::<Id>().ok()) {
            actions.push(self.voice_channel_log_action(
                format!("vcl-app-{ix}"),
                dc_intl::tr("View activity"),
                "plugin_vcl_view",
                move |this, cx| {
                    close_modal();
                    this.open_discover(super::super::discover::Place::App(app), cx);
                },
                cx,
            ));
        }
        let emoji = entry.emoji.as_ref().map(|(id, name)| {
            let kind = match id {
                Some(id) => Emoji::Custom {
                    id: *id,
                    name: name.clone(),
                },
                None => Emoji::Standard(name.clone()),
            };
            self.emoji_picture_at(&kind, false, 16., &format!("vcl-emoji-{ix}"))
        });
        div()
            .id(SharedString::from(format!("vcl-row-{ix}")))
            .flex()
            .items_center()
            .gap(px(12.))
            .py(px(8.))
            .px(px(16.))
            .min_h(px(44.))
            .rounded(px(4.))
            .hover(|style| style.bg(color("--background-mod-subtle")))
            .child(
                div()
                    .flex_none()
                    .min_w(px(72.))
                    .flex()
                    .flex_col()
                    .items_end()
                    .text_color(color("--text-muted"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(15.6))
                            .child(time),
                    )
                    .children(elapsed(since, entry.timestamp_ms).map(|elapsed| {
                        div()
                            .text_size(px(10.))
                            .line_height(px(13.))
                            .child(elapsed)
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(event, 18., tint)),
            )
            .child(self.with_tip(
                format!("vcl-avatar-tip-{ix}"),
                Tip::body(Body::Text(name.clone().into()), Side::Top),
                avatar,
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(2.))
                    .child(
                        div()
                            .id(SharedString::from(format!("vcl-name-{ix}")))
                            .max_w_full()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(FontWeight(600.))
                            .text_color(color("--text-strong"))
                            .cursor_pointer()
                            .hover(|style| style.underline())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.tip = None;
                                close_modal();
                                this.open_full_profile(user, window, cx);
                            }))
                            .child(crate::emoji_font::name(name)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .children(emoji)
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(13.))
                                    .text_color(color("--text-subtle"))
                                    .child(text),
                            )
                            .when(!actions.is_empty(), |line| {
                                line.child(
                                    div()
                                        .ml(px(4.))
                                        .flex()
                                        .items_center()
                                        .gap(px(4.))
                                        .children(actions),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    /// One of the 24px buttons after an entry's text.
    fn voice_channel_log_action(
        &self,
        id: String,
        label: &'static str,
        glyph: &'static str,
        run: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = div()
            .id(SharedString::from(id.clone()))
            .size(px(24.))
            .rounded(px(4.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style.bg(color("--background-mod-subtle")))
            .child(icon(glyph, 16., "--interactive-icon-default"))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.tip = None;
                run(this, cx);
                cx.notify();
            }));
        self.with_tip(
            format!("{id}-tip"),
            Tip::text(label, Side::Top),
            button,
            cx,
        )
        .into_any_element()
    }
}

/// The day between two entries, on a line.
fn date_line(date: &str) -> AnyElement {
    let line = || div().flex_1().h(px(1.)).bg(color("--border-subtle"));
    div()
        .flex()
        .items_center()
        .my(px(8.))
        .mx(px(16.))
        .text_size(px(12.))
        .font_weight(FontWeight(700.))
        .text_color(color("--text-muted"))
        .child(line())
        .child(div().px(px(8.)).child(dc_intl::uppercase(date)))
        .child(line())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn off_state_and_all_filters_follow_voice_channel_log() {
        let mut state = State::default();
        assert_eq!(read_in(&state), None);
        state.set_enabled(ID, true);
        let (f, ext, vol) = read_in(&state).unwrap();
        assert!(f.join_leave && f.soundboard && f.mute_deafen && f.video && f.stream && f.activity);
        assert!(!f.ignore_blocked);
        assert_eq!(ext, ".ogg");
        assert!((vol - 0.5).abs() < 1e-4);

        for key in [
            "logJoinLeave",
            "logSoundboard",
            "logMuteDeafen",
            "logVideo",
            "logStream",
            "logActivity",
        ] {
            state.set_value(ID, key, &json!(false));
        }
        state.set_value(ID, "ignoreBlockedUsers", &json!(true));
        state.set_value(ID, "soundboardFileType", &json!(".mp3"));
        state.set_value(ID, "soundboardVolume", &json!(0.85));
        let (f, ext, vol) = read_in(&state).unwrap();
        assert_eq!(
            f,
            LogFilters {
                ignore_blocked: true,
                ..LogFilters::default()
            }
        );
        assert_eq!(ext, ".mp3");
        assert!((vol - 0.85).abs() < 1e-4);
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::super::test_root::ME;
    use super::*;
    use serde_json::json;

    fn kinds(channel: Id) -> Vec<(Id, EventKind)> {
        STATE.with_borrow(|state| {
            state
                .by_channel
                .get(&channel)
                .into_iter()
                .flatten()
                .map(|entry| (entry.user_id, entry.kind))
                .collect()
        })
    }

    #[test]
    fn events_of_the_open_call_only_reach_its_list() {
        super::super::test_root::run(ID, |root, cx| {
            let state = |user: &str, channel: Value| json!({ "user_id": user, "channel_id": channel });
            let sound =
                |channel: &str| json!({ "user_id": "20", "channel_id": channel, "sound_id": "5" });
            // Somebody else's call.
            root.voice_channel_log_on_voice_state(&state("20", json!("30")), None);
            assert!(kinds(30).is_empty());
            root.fake_dm_call(30, cx);
            root.voice_channel_log_observe();
            assert_eq!(kinds(30), [(ME, EventKind::Join)]);
            STATE.with_borrow_mut(|state| state.mine.since_ms = Some(0));
            root.voice_channel_log_on_voice_state(&state("20", json!("30")), None);
            root.voice_channel_log_on_voice_state(&state("21", json!("42")), None);
            root.voice_channel_log_on_effect(&sound("30"));
            root.voice_channel_log_on_effect(&sound("42"));
            root.call = None;
            root.voice_channel_log_observe();
            assert_eq!(
                kinds(30),
                [
                    (ME, EventKind::Join),
                    (20, EventKind::Join),
                    (20, EventKind::Soundboard),
                    (ME, EventKind::Leave),
                ]
            );
            assert!(kinds(42).is_empty());
            root.open_voice_channel_log(30, cx);
            assert!(root.voice_channel_log_dialog(cx).is_some());
            assert!(close_modal());
        });
    }
}
