//! Voice: joining and leaving through op 4, handing `VOICE_SERVER_UPDATE` to `dc-voice`, and the members shown under a
//! voice channel. The join flow is `selectVoiceChannel` / `voiceStateUpdate` in the bundle; flags from
//! `computeVoiceFlags` (CLIPS_ENABLED 1, ALLOW_VOICE_RECORDING 2).

use super::lottie_icon::{self, Anim};
use super::sidebar_window::Grid;
use super::tooltip::{Body, Side, Tip};
use super::voice_panel::{Popout, Tab};
use super::voice_user_popout::VoiceUserTarget;
use super::voice_view::lottie_hover;
use super::{Root, color};
use crate::net::Request;
use crate::parity::Parity;
use dc_state::Id;
use gpui::{AnyElement, Context, FontWeight, IntoElement, div, img, prelude::*, px};
use tracing::info;

/// `CLIPS_ENABLED`: the Clips setting "Enable Clipping" (advertised in op 4 voice flags).
const CLIPS_ENABLED: u64 = 1;
/// `ALLOW_VOICE_RECORDING`: the Data & Privacy switch "Allow my voice to be recorded in Clips".
const ALLOW_VOICE_RECORDING: u64 = 2;

pub(crate) struct Call {
    /// The number of the voice connection this call opened last; 0 before the first.
    pub(super) generation: u64,
    pub guild: Id,
    pub channel: Id,
    pub(super) controls: dc_voice::Controls,
    /// The connection was handed to `dc-voice`.
    started: bool,
    pub connected: bool,
    /// When the media connection came up: the call timer in the sidebar counts from here.
    pub connected_at: Option<std::time::Instant>,
    /// Who the media connection says is in the call (`ClientConnected` / `ClientDisconnected`), for the
    /// `rtcConnectionJoinSounds` experiment.
    rtc_users: Vec<u64>,
    tracker: super::voice_sounds::RtcTracker,
    /// `RTCConnection`'s measurements, for the panel.
    pub stats: super::voice_panel::CallStats,
    /// Our camera is on (`Event::VideoState`), reported as `self_video` in op 4.
    pub camera: bool,
    /// Negotiated DAVE protocol version (`0` when unencrypted / Stage transport-only; `1` once DAVE is active).
    pub dave_version: u16,
    /// The flags each participant's client announced (`RTC_CONNECTION_FLAGS`).
    pub flags: std::collections::HashMap<u64, u64>,
    /// `RTCConnection`'s reconnect (`dc_voice::reconnect`): 1 to 10 s, without end, on the same endpoint and token.
    retry: dc_voice::reconnect::Reconnect,
    /// `RTCConnection.state` (module 921747), for the panel.
    pub rtc_state: dc_voice::RtcState,
    /// `rtc_connection_id` of op 1, renewed when the endpoint or token changes.
    rtc_connection_id: String,
    /// The endpoint and token the last connection used.
    rtc_server: Option<(String, String)>,
    /// The last `RTC_CONNECTED` or `RTC_CONNECTION_PING` (`y` of module 495867), for the 5 minute rejoin cutoff.
    rtc_activity: Option<std::time::Instant>,
    /// True once the call has reached `Event::Connected` at least once (avoids replaying the initial
    /// join chime on silent RTC reconnects, matching `495867.js`).
    ever_connected: bool,
    /// Someone else was ever connected to the call (`getWasEverMultiParticipant` of module 495867), which the voice
    /// feedback survey asks for (module 409181).
    pub(super) ever_multi: bool,
    /// `hasUsedBackgroundInCall` of VideoBackgroundStore (module 912630): our camera was on with a video background
    /// in this channel, so leaving asks for the video background survey (module 932140) instead of the call's.
    pub(super) used_background: bool,
}

impl Call {
    /// `RTCConnection.hostname`: the voice server's host without its port, empty before one is known.
    pub(super) fn hostname(&self) -> &str {
        let endpoint = self
            .rtc_server
            .as_ref()
            .map_or("", |(endpoint, _)| endpoint.as_str());
        let host = endpoint.rsplit("//").next().unwrap_or(endpoint);
        host.split([':', '/']).next().unwrap_or(host)
    }

    /// `getUserIds()` is more than this client (module 83942 `c`).
    pub fn has_others(&self, me: Option<Id>) -> bool {
        self.rtc_users.iter().any(|user| Some(*user) != me)
    }

    /// `SecureFramesVerifiedStore.isCallVerified()` (modules 707890, 665691 `bG`, 681281):
    /// true when DAVE E2EE is active (`dave_version > 0`), at least one other participant is
    /// connected, and every connected remote participant is in `verified_users`.
    pub fn is_call_verified(
        &self,
        me: Option<Id>,
        verified_users: &std::collections::HashSet<Id>,
    ) -> bool {
        self.dave_version > 0
            && self.has_others(me)
            && self
                .rtc_users
                .iter()
                .filter(|uid| Some(**uid) != me)
                .all(|uid| verified_users.contains(uid))
    }

    /// Connected media participants currently reported on the call.
    pub(super) fn rtc_users(&self) -> &[u64] {
        &self.rtc_users
    }

    /// Replaces the media connection's peer list for capture fixtures.
    #[cfg(feature = "capture")]
    pub(super) fn set_rtc_users(&mut self, users: Vec<u64>) {
        self.rtc_users = users;
    }
}

/// Whether a voice state of this account with the session `theirs` takes the call `(guild, channel)` of the session
/// `own` away: another session, in the same guild (a server) or the same channel (a call).
fn taken_elsewhere(own: &str, theirs: &str, ours: (Id, Id), state: (Id, Option<Id>)) -> bool {
    // A state without a channel (that session left) names no guild in the official check either.
    own != theirs
        && state
            .1
            .is_some_and(|channel| (ours.0 != 0 && state.0 == ours.0) || channel == ours.1)
}

/// After close code 4014 with our voice state still in the channel (a moderator move), how long the call waits for the
/// `VOICE_SERVER_UPDATE` that reconnects it. A value of ours: the pinned bundle shows no such wait.
const MOVE_SERVER_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// What a call does when [`MOVE_SERVER_WAIT`] ran out after a move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterMoveWait {
    /// The call reconnected, ended or was replaced meanwhile: nothing to do.
    Nothing,
    /// The voice server stored for the call is used again.
    Restart,
    /// No voice server for the call is known: it ends.
    End,
}

/// `call`: (started, connected, generation) of the call now; `generation` is the one the move closed; `server` whether
/// a voice server for the call is stored.
fn after_move_wait(
    call: Option<(bool, bool, u64)>,
    generation: u64,
    server: bool,
) -> AfterMoveWait {
    match call {
        Some((true, false, now)) if now == generation => {
            if server {
                AfterMoveWait::Restart
            } else {
                AfterMoveWait::End
            }
        }
        _ => AfterMoveWait::Nothing,
    }
}

/// The first character of the source's name in capitals (`text-transform: uppercase`), or a question mark.
/// `A` of module 277680: the stream row's title is the stream's `sourceName` (the window's title, or the screen's name
/// as the Go Live modal showed it), Go Live (`FeUKeA`) without one. The icon takes it without ASCII punctuation.
fn stream_titles(source_name: Option<&str>) -> (String, String) {
    let title = match source_name {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => dc_intl::t("FeUKeA").to_owned(),
    };
    let sanitized = title
        .chars()
        .filter(|c| !c.is_ascii_punctuation())
        .collect();
    (title, sanitized)
}

/// The letter on the icon without a picture (module 118277: `t[0] ?? "?"`), as written, not capitalised.
fn source_letter(sanitized: &str) -> String {
    sanitized
        .chars()
        .next()
        .map(String::from)
        .unwrap_or_else(|| "?".to_owned())
}

/// `H` of module 483364 (`useStreamQualityIndicator`): the line under the stream row's title, `1440p 60 FPS`, left out
/// for 720p below 60 FPS. The `2026-05-frontier-tuning` mask (507756) is off in its default config.
fn stream_quality_line(resolution: dc_media::screen::Resolution, fps: u32) -> Option<String> {
    if resolution == dc_media::screen::Resolution::P720 && fps != 60 {
        return None;
    }
    // `zr` of module 753070: "Source" for the source's own size, else `{resolution}p`; `Bs` of 650338: `{fps}FPS`.
    let resolution = match resolution.height() {
        0 => dc_intl::t("XjXqzh").to_owned(),
        height => dc_intl::t!("TEOC0I", resolution = height),
    };
    Some(format!("{resolution} {}", dc_intl::t!("Qb44XH", fps = fps)))
}

/// What a call does once the reconnect backoff ran out (`reconnect` of `RTCConnection`, module 921747): connect
/// again on the endpoint and token it has, never by asking for a new voice server. Without one (the server said
/// `endpoint: null`) the call waits in `AWAITING_ENDPOINT` for the next `VOICE_SERVER_UPDATE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AfterFailedWait {
    /// The call reconnected, ended, or moved to another connection meanwhile.
    Nothing,
    /// Connect again on the stored server.
    Restart,
}

fn after_failed_wait(call: Option<(bool, bool, u64)>, generation: u64) -> AfterFailedWait {
    match call {
        Some((true, false, now)) if now == generation => AfterFailedWait::Restart,
        _ => AfterFailedWait::Nothing,
    }
}

/// `D` of module 495867: a new gateway session finds the call's media connection idle for 5 minutes or more
/// (`(0,s.tB)()-y>=3e5`), and the call is left (`didReconnectTimeOut` then `disconnect`).
pub(super) const REJOIN_CUTOFF: std::time::Duration = std::time::Duration::from_secs(300);

fn rejoin_timed_out(activity: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    activity.is_some_and(|at| now.saturating_duration_since(at) >= REJOIN_CUTOFF)
}

/// The connection the wait after a move started over ([`MOVE_SERVER_WAIT`]); 0 for none.
static MOVE_RETRY: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Numbers the voice connections this process opens.
static VOICE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Root {
    fn voice_flags(&self) -> u64 {
        let mut flags = 0;
        if self.clips_enabled() {
            flags |= CLIPS_ENABLED;
        }
        if self.pref_on("clips_allow_voice_recording_setting", true) {
            flags |= ALLOW_VOICE_RECORDING;
        }
        flags
    }

    pub(super) fn send_voice_state(&self, guild: Id, channel: Option<Id>) {
        let _ = self.requests.send(Request::VoiceState {
            guild,
            channel,
            self_mute: self.announced_mute(),
            self_deaf: self.self_deaf,
            self_video: self.call.as_ref().is_some_and(|call| call.camera),
            flags: self.voice_flags(),
        });
    }

    pub(super) fn join_voice(&mut self, guild: Id, channel: Id, cx: &mut Context<Self>) {
        // A Stage with blocked or ignored people, or full of video seats, asks first (module 129095, 597798).
        if self
            .call
            .as_ref()
            .is_none_or(|call| call.channel != channel)
            && let Some(alert) = self.stage_join_alert(guild, channel)
        {
            self.open_voice_alert(alert, cx);
            return;
        }
        // Any other full channel: "Channel is full" (module 361698, from the same select of module 597798).
        if self
            .call
            .as_ref()
            .is_none_or(|call| call.channel != channel)
            && self.voice_channel_is_full(guild, channel)
        {
            if self.wait_for_slot_prompt(guild, channel, cx) {
                return;
            }
            self.open_voice_alert(super::voice_alerts::VoiceAlert::ChannelFull, cx);
            return;
        }
        self.join_voice_now(guild, channel, cx);
    }

    /// Joins without the Stage questions: what "Got it, thanks" of the blocked warning does.
    pub(super) fn join_voice_now(&mut self, guild: Id, channel: Id, cx: &mut Context<Self>) {
        self.join_voice_shown(guild, channel, true, cx);
    }

    /// `selectVoiceChannel` without opening the channel's view: the idle move to the AFK channel (module 596339).
    pub(super) fn move_voice_quietly(&mut self, guild: Id, channel: Id, cx: &mut Context<Self>) {
        self.join_voice_shown(guild, channel, false, cx);
    }

    fn join_voice_shown(&mut self, guild: Id, channel: Id, show: bool, cx: &mut Context<Self>) {
        if let Some(call) = &self.call {
            if call.channel == channel {
                if !show {
                    return;
                }
                // The row of the call this client is in opens its view.
                self.show_call_channel(guild, channel, cx);
                return;
            }
            call.controls.disconnect();
            // Nothing of the call that is left goes on in the next one: the streams watched and sent there end.
            self.streams_stop_all(cx);
            self.instant_screenshare_on_voice_end();
        }
        self.soundboard_stop();
        self.soundboard_echo.set_channel(Some(channel));
        // A new connection of this session (`S = null`): the notice of a call taken elsewhere goes.
        self.vv.notices.clear();
        info!("joining voice");
        crate::sounds::prefetch_call_sounds();
        self.open_call(guild, channel);
        super::voice_panel::rtc_debug::on_voice_channel_select(Some(channel), cx);
        self.voice_channel_selected(channel);
        if let Some(sound) = super::voice_sounds::connect_start_sound(
            self.rtc_join_sounds(),
            self.room(guild, channel),
        ) {
            crate::sounds::play_event(sound);
        }
        self.send_voice_state(guild, Some(channel));
        self.video_call_started(cx);
        self.sync_ptt_hook();
        self.vv.invite_suggestions.clear();
        if show {
            self.show_call_channel(guild, channel, cx);
        }
        self.sync_dm_call_idle_timer(cx);
        self.status_while_active_sync(cx);
        self.update_power_mode(cx);
        cx.notify();
    }

    /// The call of this client, not yet connected: it waits for the voice server and our own voice state.
    fn open_call(&mut self, guild: Id, channel: Id) {
        self.open_call_with(guild, channel, dc_voice::Controls::new());
    }

    /// [`Self::open_call`] with these controls: a restart passes the old call's `rejoin()`, which keeps the media
    /// hub and playout that running Go Live streams were given (a fresh one left their sound on a playout no longer
    /// played).
    fn open_call_with(&mut self, guild: Id, channel: Id, controls: dc_voice::Controls) {
        self.clips_stop_mic();
        // The connection of a call this one replaces (a move to another channel) no longer tells who stops speaking.
        self.speaking.clear();
        controls.set_self_mute(self.engine_mute());
        controls.set_self_deaf(self.self_deaf);
        self.give_call_the_mix(&controls);
        self.call = Some(Call {
            stats: Default::default(),
            camera: false,
            guild,
            channel,
            controls,
            started: false,
            connected: false,
            connected_at: None,
            rtc_users: Vec::new(),
            flags: std::collections::HashMap::new(),
            dave_version: 0,
            tracker: Default::default(),
            generation: 0,
            retry: dc_voice::reconnect::Reconnect::new(),
            rtc_state: dc_voice::RtcState::AwaitingEndpoint,
            rtc_connection_id: dc_voice::rtc_connection_id(),
            rtc_server: None,
            rtc_activity: None,
            ever_connected: false,
            ever_multi: false,
            used_background: false,
        });
        self.stores.voice_server = None;
    }

    /// The voice connection of the call starts over, in the same channel: the service named another voice server
    /// (a region change, a failover), or the gateway session is a new one and the voice state has to be sent again
    /// (`tell`). Active Go Live streams remain running, and a camera that is on stays on: `CONNECTION_OPEN` and a new
    /// voice server leave the video state of module 754712 alone, and the new connection opens the camera again.
    fn restart_call(&mut self, tell: bool, cx: &mut Context<Self>) {
        let Some(call) = self.call.take() else {
            return;
        };
        info!("voice: connection starts over");
        let retry = call.retry;
        let rtc_connection_id = call.rtc_connection_id.clone();
        let rtc_server = call.rtc_server.clone();
        let rtc_activity = call.rtc_activity;
        let ever_connected = call.ever_connected;
        let ever_multi = call.ever_multi;
        let used_background = call.used_background;
        let camera = call.camera;
        let controls = call.controls.rejoin();
        call.controls.disconnect();
        self.vv.invite_suggestions.on_disconnect_for_reconnect();
        let server = self.stores.voice_server.take();
        self.open_call_with(call.guild, call.channel, controls);
        if let Some(restarted) = self.call.as_mut() {
            restarted.retry = retry;
            restarted.rtc_connection_id = rtc_connection_id;
            restarted.rtc_server = rtc_server;
            restarted.rtc_activity = rtc_activity;
            restarted.ever_connected = ever_connected;
            restarted.ever_multi = ever_multi;
            restarted.used_background = used_background;
            restarted.camera = camera;
        }
        if !tell {
            self.stores.voice_server = server;
        }
        if tell {
            self.send_voice_state(call.guild, Some(call.channel));
        }
        self.video_call_started(cx);
        self.sync_ptt_hook();
        self.sync_qos();
        cx.notify();
    }

    /// After a dispatch reached the stores: what it means for the voice connection of the call here.
    pub(super) fn voice_after_dispatch(&mut self, name: &str, cx: &mut Context<Self>) {
        crate::sounds::set_current_user(self.stores.current_user.as_ref().map(|user| user.id));
        if name == "READY" {
            crate::sounds::prefetch_call_sounds();
            self.vv.notices.clear();
        }
        let Some(call) = &self.call else {
            return;
        };
        match name {
            // A session that could not be resumed: the service has dropped its voice state, and a call in a
            // direct message is asked for again, whichever channel is open.
            "READY" => {
                let (guild, channel) = (call.guild, call.channel);
                if rejoin_timed_out(call.rtc_activity, std::time::Instant::now()) {
                    info!("voice: the call was idle past the rejoin cutoff; leaving");
                    self.end_voice(true, cx);
                    self.sync_dm_call_idle_timer(cx);
                    return;
                }
                self.restart_call(true, cx);
                if guild == 0 {
                    let private = self
                        .stores
                        .private_channels
                        .iter()
                        .any(|dm| dm.id == channel);
                    self.stores.calls.connect_channel(channel, private, true);
                    self.calls_after_dispatch_effects();
                }
            }
            "VOICE_SERVER_UPDATE"
                if call.started
                    && self.stores.voice_server.as_ref().is_some_and(|server| {
                        server.guild_id == call.guild
                            && (call.guild != 0 || server.channel_id == Some(call.channel))
                    }) =>
            {
                self.restart_call(false, cx);
            }
            // `endpoint: null` (`connect(null, ...)`): the socket goes and the call waits for the next server.
            "VOICE_SERVER_UPDATE" if call.started && self.stores.voice_server.is_none() => {
                info!("voice: the voice server is gone; awaiting an endpoint");
                self.restart_call(false, cx);
                if let Some(call) = self.call.as_mut() {
                    call.rtc_state = dc_voice::RtcState::AwaitingEndpoint;
                }
            }
            "CALL_DELETE" if call.guild == 0 => {
                // `dc-state` already deleted the DM call record and channel voice states for the deleted channel.
                // Clean up only if this active DM call's channel no longer has a call or our voice state.
                let channel = call.channel;
                let me = self.stores.current_user.as_ref().map(|user| user.id);
                let has_own_state = me.is_some_and(|own| {
                    self.stores
                        .voice_members(0, channel)
                        .iter()
                        .any(|state| state.user_id == own)
                });
                if self.stores.calls.get_call(channel).is_none() && !has_own_state {
                    self.end_voice(false, cx);
                }
            }
            _ => {}
        }
        self.sync_dm_call_idle_timer(cx);
    }

    #[cfg(feature = "capture")]
    fn fake_call_rtc_users(&self, guild: Id, channel: Id) -> Vec<u64> {
        let mut rtc_users = Vec::new();
        for state in self.stores.voice_members(guild, channel) {
            if !rtc_users.contains(&state.user_id) {
                rtc_users.push(state.user_id);
            }
        }
        if let Some(me) = self.stores.current_user.as_ref().map(|user| user.id)
            && !rtc_users.contains(&me)
        {
            rtc_users.push(me);
        }
        rtc_users
    }

    /// Harness only: this account "in" the call of a DM without any voice state sent anywhere or any media opened,
    /// for frames of the in-call screens. Nothing leaves the process.
    #[cfg(feature = "capture")]
    pub(super) fn fake_dm_call(&mut self, channel: Id, cx: &mut Context<Self>) {
        self.clips_stop_mic();
        let rtc_users = self.fake_call_rtc_users(0, channel);
        self.call = Some(Call {
            stats: Default::default(),
            camera: false,
            guild: 0,
            channel,
            controls: dc_voice::Controls::new(),
            started: true,
            connected: true,
            connected_at: Some(std::time::Instant::now()),
            rtc_users,
            flags: std::collections::HashMap::new(),
            dave_version: 1,
            tracker: Default::default(),
            generation: 0,
            retry: dc_voice::reconnect::Reconnect::new(),
            rtc_state: dc_voice::RtcState::RtcConnected,
            rtc_connection_id: dc_voice::rtc_connection_id(),
            rtc_server: None,
            rtc_activity: Some(std::time::Instant::now()),
            ever_connected: true,
            ever_multi: true,
            used_background: false,
        });
        self.update_power_mode(cx);
        self.start_voice_tick(cx);
        self.sync_dm_call_idle_timer(cx);
    }

    /// Harness only: this account "in" a Stage of a guild, as above: no voice state, no media, nothing leaves the
    /// process (`ch call <channel>`).
    #[cfg(feature = "capture")]
    pub(super) fn fake_guild_call(&mut self, guild: Id, channel: Id) {
        self.clips_stop_mic();
        let rtc_users = self.fake_call_rtc_users(guild, channel);
        let dave_version = u16::from(!self.is_stage_voice_channel(guild, channel));
        self.call = Some(Call {
            stats: Default::default(),
            camera: false,
            guild,
            channel,
            controls: dc_voice::Controls::new(),
            started: true,
            connected: true,
            connected_at: Some(std::time::Instant::now()),
            rtc_users,
            flags: std::collections::HashMap::new(),
            dave_version,
            tracker: Default::default(),
            generation: 0,
            retry: dc_voice::reconnect::Reconnect::new(),
            rtc_state: dc_voice::RtcState::RtcConnected,
            rtc_connection_id: dc_voice::rtc_connection_id(),
            rtc_server: None,
            rtc_activity: Some(std::time::Instant::now()),
            ever_connected: true,
            ever_multi: true,
            used_background: false,
        });
        self.vv.invite_suggestions.on_connected(
            channel,
            true,
            std::time::Instant::now(),
            super::motion::reduced(),
        );
    }

    /// A guild call opens the voice channel (preserving persisted full-view chat when returning from sidebar);
    /// a DM or group DM call opens its channel, whose call area shows it.
    fn show_call_channel(&mut self, guild: Id, channel: Id, cx: &mut Context<Self>) {
        if guild == 0 {
            self.select_home(Some(channel));
        } else {
            self.open_voice_view_mode(guild, channel, false, cx);
        }
    }

    pub(super) fn leave_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(ch) = self
            .call
            .as_ref()
            .filter(|call| call.connected)
            .map(|call| call.channel)
            && self.exit_sounds_send_before_leave(ch, cx)
        {
            self.finish_leave_after_exit_sound(cx);
            return;
        }
        self.finish_leave_voice(cx);
    }

    pub(super) fn finish_leave_voice(&mut self, cx: &mut Context<Self>) {
        self.voice_left_by_hand(cx);
        self.voice_rejoin_on_leave();
        self.end_voice(true, cx);
    }

    /// The account joined voice from another device (`VOICE_STATE_UPDATES` of `SelectedChannelStore`, module 309010,
    /// and `RTCConnectionStore`, module 495867): a voice state of this user with another session, in the guild or the
    /// channel of the call here, takes the call away from this client. Nothing is sent: the service already moved it.
    pub(super) fn voice_state_of_other_session(
        &mut self,
        data: &serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let id =
            |value: &serde_json::Value| value.as_str().and_then(|text| text.parse::<Id>().ok());
        let Some(call) = &self.call else {
            return;
        };
        let me = self.stores.current_user.as_ref().map(|me| me.id);
        if me.is_none() || id(&data["user_id"]) != me {
            return;
        }
        let (Some(own), Some(theirs)) = (
            self.stores.session_id.as_deref(),
            data["session_id"].as_str(),
        ) else {
            return;
        };
        // The service took this session out of voice (disconnected by a moderator, removed from the group, the
        // call ended): the call here is over. A call that has not connected yet may still see the state of the one
        // left before it, which is not about it.
        if own == theirs
            && call.started
            && id(&data["channel_id"]).is_none()
            && id(&data["guild_id"]).unwrap_or(0) == call.guild
        {
            self.end_voice(false, cx);
            return;
        }
        if taken_elsewhere(
            own,
            theirs,
            (call.guild, call.channel),
            (id(&data["guild_id"]).unwrap_or(0), id(&data["channel_id"])),
        ) {
            // Module 495867: `S = i.channelId`, which raises the VOICE_DISABLED notice (module 596339).
            let (guild, channel) = (call.guild, call.channel);
            self.vv.notices.voice_taken(guild, channel);
            self.end_voice(false, cx);
        }
    }

    /// The account session ends while in a call: `CONNECTION_CLOSED` after `LOGOUT` destroys the RTC connection
    /// (module 495867 `w()`). No voice state is sent from here; the gateway sends its leave as it shuts down.
    pub(super) fn end_voice_for_session_end(&mut self, cx: &mut Context<Self>) {
        self.end_voice(false, cx);
    }

    /// Ends the call here; `tell` sends the voice state that leaves the channel.
    #[track_caller]
    pub(super) fn end_voice(&mut self, tell: bool, cx: &mut Context<Self>) {
        // Which path ended the call: a stream that dropped with it was otherwise unexplained in the log.
        if self.call.is_some() {
            info!(at = %std::panic::Location::caller(), tell, "voice call ended");
        }
        self.soundboard_stop();
        self.soundboard_echo.set_channel(None);
        self.streams_stop_all(cx);
        self.instant_screenshare_on_voice_end();
        self.leave_activity_on_call_end(cx);
        // Out of voice, Voice Activity is allowed again (`wA` with no channel).
        self.vad = super::vad_permission::VadState::default();
        // Who speaks is known from the voice connection only: the `Disconnected` of the one ending here no longer
        // reaches `on_voice_event` once the call is gone, so a ring lit at the end would stay on in the channel list.
        self.speaking.clear();
        let had_call = self.call.is_some();
        if let Some(call) = self.call.take() {
            if call.connected
                && let Some(sound) =
                    super::voice_sounds::disconnect_sound(self.room(call.guild, call.channel))
            {
                crate::sounds::play_event(sound);
            }
            call.controls.set_video_sink(None);
            call.controls.disconnect();
            if tell {
                self.send_voice_state(call.guild, None);
            }
            self.voice_call_ended();
        }
        self.sync_qos();
        self.video_stop_frames();
        self.video_release(cx);
        self.clear_go_live_thumbnails(cx);
        if had_call {
            self.schedule_media_memory_reclaim(true, cx);
        }
        self.status_while_active_sync(cx);
        // The layout chosen in a call is that call's: the next one starts with its chat, its people and the grid.
        self.dmc.no_chat = false;
        self.vv.members_hidden = false;
        self.vv.invite_suggestions.clear();
        self.call_controls_moved();
        self.vv.focus = Default::default();
        // The popped-out window and what was dragged belong to the call, whether or not the main window draws.
        self.call_popout_frame(cx);
        self.close_rtc_debug(cx);
        super::voice_panel::rtc_debug::clear_live_rtc_stats(cx);
        self.sync_dm_call_idle_timer(cx);
        self.clips_sync_mic(cx);
        self.sync_ptt_hook();
        cx.notify();
    }

    pub(super) fn toggle_self_mute(&mut self, cx: &mut Context<Self>) {
        if self.vad_blocks_mute_toggle(cx) {
            return;
        }
        let before = (self.self_mute || self.self_deaf, self.self_deaf);
        self.self_mute = !(self.self_mute || self.self_deaf);
        // Unmuting while deafened undeafens too, as the official toggle does.
        if !self.self_mute {
            self.self_deaf = false;
        }
        self.after_voice_toggle(before, cx);
    }

    pub(super) fn toggle_self_deaf(&mut self, cx: &mut Context<Self>) {
        let before = (self.self_mute || self.self_deaf, self.self_deaf);
        self.self_deaf = !self.self_deaf;
        self.after_voice_toggle(before, cx);
    }

    /// `before`/after: (effectively muted, deafened). Each change sounds, in a call or not: `Sa` asks for a call only as
    /// long as the microphone's permission is not known (`audioPermissionReady`), which it is here from the start.
    fn after_voice_toggle(&mut self, before: (bool, bool), cx: &mut Context<Self>) {
        super::local_audio::save_self_voice(self.self_mute, self.self_deaf);
        self.sync_ptt_sounds();
        self.clips_sync_mic_muted();
        // Deafened, nothing the soundboard plays is heard.
        if self.self_deaf {
            self.soundboard_stop();
        }
        if let Some(sound) = super::voice_sounds::toggle_sound(
            before,
            (self.self_mute || self.self_deaf, self.self_deaf),
        ) {
            crate::sounds::play_event(sound);
        }
        if let Some(call) = &self.call {
            call.controls.set_self_mute(self.engine_mute());
            call.controls.set_self_deaf(self.self_deaf);
            self.send_voice_state(call.guild, Some(call.channel));
            if self.self_deaf != before.1 {
                self.vc_narrator_on_self_deaf(self.self_deaf);
            } else if self.self_mute != before.0 {
                self.vc_narrator_on_self_mute(self.self_mute);
            }
        }
        cx.notify();
    }

    /// Once the gateway has named the voice server and our session, the call can connect.
    pub(super) fn maybe_connect_voice(&mut self) {
        let Some(me) = self.stores.current_user.as_ref().map(|user| user.id) else {
            return;
        };
        let stage = self
            .call
            .as_ref()
            .is_some_and(|call| self.is_stage_voice_channel(call.guild, call.channel));
        let Some(call) = self.call.as_mut() else {
            return;
        };
        if call.started {
            return;
        }
        let Some(server) = self.stores.voice_server.as_ref().filter(|server| {
            server.guild_id == call.guild
                && (call.guild != 0 || server.channel_id == Some(call.channel))
        }) else {
            call.rtc_state = dc_voice::RtcState::AwaitingEndpoint;
            return;
        };
        // Another device of this account may be in the same channel: only this client's own state names its session.
        let own = self.stores.session_id.as_deref();
        let Some(session) = self
            .stores
            .voice_members(call.guild, call.channel)
            .into_iter()
            .find(|state| state.user_id == me && own.is_none_or(|own| own == state.session_id))
            .map(|state| state.session_id.clone())
        else {
            return;
        };
        call.started = true;
        // `connect(endpoint, token)`: another endpoint or token after a first one is another RTC connection.
        let used = (server.endpoint.clone(), server.token.clone());
        if call.rtc_server.as_ref().is_some_and(|last| *last != used) {
            call.rtc_connection_id = dc_voice::rtc_connection_id();
        }
        call.rtc_server = Some(used);
        call.rtc_state = dc_voice::RtcState::Connecting;
        call.generation = VOICE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let generation = call.generation;
        let join = dc_voice::Join {
            endpoint: server.endpoint.clone(),
            token: server.token.clone(),
            session_id: session,
            // A private call names the channel as its server (`VOICE_SERVER_UPDATE` has no guild_id).
            server_id: if call.guild == 0 {
                call.channel
            } else {
                call.guild
            },
            channel_id: call.channel,
            user_id: me,
            stage,
            rtc_connection_id: call.rtc_connection_id.clone(),
            report_no_route: call.retry.report_no_route(),
        };
        let _ = self.requests.send(Request::VoiceConnect {
            join,
            controls: call.controls.clone(),
            generation,
        });
    }

    pub(super) fn on_voice_event(
        &mut self,
        generation: u64,
        event: dc_voice::Event,
        cx: &mut Context<Self>,
    ) {
        // A connection that was replaced (another call, a new voice server) or whose call ended still reports its
        // last events: they are not about the call here.
        if self.call.as_ref().map(|call| call.generation) != Some(generation) {
            return;
        }
        let sync_idle = matches!(
            event,
            dc_voice::Event::Connected
                | dc_voice::Event::ClientConnected { .. }
                | dc_voice::Event::ClientDisconnected { .. }
                | dc_voice::Event::Disconnected { .. }
        );
        match event {
            dc_voice::Event::Connected => {
                info!("voice connected");
                let is_stage = self
                    .call
                    .as_ref()
                    .is_some_and(|call| self.is_stage_voice_channel(call.guild, call.channel));
                let first_connect = self.call.as_ref().is_some_and(|call| !call.ever_connected);
                if let Some(call) = self.call.as_mut() {
                    call.connected = true;
                    call.ever_connected = true;
                    call.connected_at
                        .get_or_insert_with(std::time::Instant::now);
                    call.dave_version = u16::from(!is_stage);
                    call.retry.secured();
                    call.rtc_activity = Some(std::time::Instant::now());
                }
                // `RTC_CONNECTION_STATE` runs PermissionVADStore's check (`vad_permission.rs`).
                self.sync_vad_permission();
                if first_connect
                    && let Some(call) = &self.call
                    && let Some(sound) = super::voice_sounds::connected_sound(
                        self.rtc_join_sounds(),
                        self.room(call.guild, call.channel),
                    )
                {
                    crate::sounds::play_event(sound);
                }
                if let Some(call) = &self.call
                    && call.guild != 0
                {
                    let ch = call.channel;
                    self.voice_invite_on_connected(ch, first_connect, cx);
                }
                self.voice_connection_started(cx);
                self.rtc_step();
                super::voice_panel::rtc_debug::ingest_call_rtc_stats(self, cx);
                self.sync_ptt_hook();
                self.game_share_pending(cx);
                // Voice always establishes before Go Live streams start (`921747.js` / `225123.js`).
                self.stream_pending_watch(cx);
                self.dm_auto_watch(cx);
                self.instant_screenshare_on_voice_connect(first_connect, cx);
            }
            dc_voice::Event::SpeakingChanged { user_id, speaking } => {
                // `SPEAKING` of the account itself is activity to `IdleStore` (module 885576).
                let mine = self.stores.current_user.as_ref().map(|me| me.id) == Some(user_id);
                if speaking && mine {
                    self.note_activity();
                }
                if mine {
                    self.spotify_speaking(speaking, cx);
                }
                if speaking {
                    self.speaking.insert(user_id);
                } else {
                    self.speaking.remove(&user_id);
                }
                self.overlay.tally.1 = self.overlay.tally.1.saturating_add(1);
                self.orbolay_speaking(user_id, speaking);
                self.rpc_speaking(user_id, speaking);
            }
            dc_voice::Event::Ping { ms } => {
                if let Some(call) = self.call.as_mut() {
                    call.stats.ping(ms);
                    call.rtc_activity = Some(std::time::Instant::now());
                }
                super::voice_panel::rtc_debug::ingest_call_rtc_stats(self, cx);
            }
            dc_voice::Event::State(state) => {
                if let Some(call) = self.call.as_mut() {
                    call.rtc_state = state;
                }
            }
            dc_voice::Event::ProtocolSelected => {
                if let Some(call) = self.call.as_mut() {
                    call.retry.routed();
                }
            }
            dc_voice::Event::OutboundLoss { percent } => {
                if let Some(call) = self.call.as_mut() {
                    call.stats.set_loss(percent);
                }
            }
            dc_voice::Event::InboundAudioLoss { percent } => {
                if let Some(call) = self.call.as_mut() {
                    call.stats.set_inbound_loss(percent);
                }
            }
            dc_voice::Event::PrivacyCode(code) => {
                if let Some(call) = self.call.as_mut() {
                    call.stats.set_privacy_code(code);
                }
            }
            dc_voice::Event::Flags { user_id, flags } => {
                if let Some(call) = self.call.as_mut() {
                    call.flags.insert(user_id, flags);
                }
            }
            dc_voice::Event::ClientConnected { user_id } => {
                if let Some(call) = self.call.as_mut()
                    && !call.rtc_users.contains(&user_id)
                {
                    call.rtc_users.push(user_id);
                    call.ever_multi = true;
                }
                self.rtc_step();
            }
            dc_voice::Event::ClientDisconnected { user_id } => {
                if let Some(call) = self.call.as_mut() {
                    call.rtc_users.retain(|user| *user != user_id);
                }
                self.rtc_step();
            }
            dc_voice::Event::Disconnected { reason } => {
                info!("voice disconnected: {reason:?}");
                self.speaking.clear();
                self.soundboard_stop();
                self.soundboard_echo.set_channel(None);
                let dropped = self
                    .call
                    .as_ref()
                    .filter(|call| call.connected)
                    .map(|call| (call.guild, call.channel));
                if let Some(call) = self.call.as_mut() {
                    call.connected = false;
                    call.rtc_users.clear();
                    call.rtc_state = dc_voice::RtcState::Disconnected;
                }
                // Close code 4014: the service removed this session from the channel, and nothing rejoins it.
                // A move to another channel closes with the same code, and then our voice state is in that channel.
                let own = self.stores.session_id.as_deref();
                let me = self.stores.current_user.as_ref().map(|me| me.id);
                let still_in = self.call.as_ref().is_some_and(|call| {
                    self.stores
                        .voice_members(call.guild, call.channel)
                        .into_iter()
                        .any(|state| {
                            Some(state.user_id) == me
                                && own.is_none_or(|own| own == state.session_id)
                        })
                });
                // A connection that the wait below started over and that was closed the same way again is not tried a
                // third time: the stored server does not take this session.
                let retried = MOVE_RETRY.load(std::sync::atomic::Ordering::Relaxed) == generation;
                let moved_reconnecting =
                    reason == dc_voice::DisconnectReason::Kicked && still_in && !retried;
                let retry = if moved_reconnecting {
                    None
                } else {
                    self.call.as_mut().and_then(|call| {
                        match call.retry.after(&reason, &mut rand::rng()) {
                            dc_voice::reconnect::Next::Retry(delay) => Some(delay),
                            dc_voice::reconnect::Next::Stop => None,
                        }
                    })
                };
                let recoverable = retry.is_some();
                let will_reconnect = moved_reconnecting || recoverable;
                // Only play the disconnect sound when the call actually ends (`495867.js`), never on
                // transient reconnects (`willReconnect: true`).
                if !will_reconnect
                    && let Some((guild, channel)) = dropped
                    && let Some(sound) =
                        super::voice_sounds::disconnect_sound(self.room(guild, channel))
                {
                    crate::sounds::play_event(sound);
                }
                self.voice_call_ended();
                super::voice_panel::rtc_debug::clear_live_rtc_stats(cx);
                self.rtc_step();
                self.sync_ptt_hook();
                if reason == dc_voice::DisconnectReason::Kicked && (!still_in || retried) {
                    self.end_voice(false, cx);
                } else if moved_reconnecting {
                    // Moved: the new voice server normally follows; without one the call would wait forever.
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(MOVE_SERVER_WAIT).await;
                        let _ = this.update(cx, |root, cx| {
                            let call = root
                                .call
                                .as_ref()
                                .map(|call| (call.started, call.connected, call.generation));
                            let server = root.call.as_ref().is_some_and(|call| {
                                root.stores.voice_server.as_ref().is_some_and(|server| {
                                    server.guild_id == call.guild
                                        && (call.guild != 0
                                            || server.channel_id == Some(call.channel))
                                })
                            });
                            match after_move_wait(call, generation, server) {
                                AfterMoveWait::Restart => {
                                    root.restart_call(false, cx);
                                    root.maybe_connect_voice();
                                    if let Some(call) = &root.call {
                                        MOVE_RETRY.store(
                                            call.generation,
                                            std::sync::atomic::Ordering::Relaxed,
                                        );
                                    }
                                }
                                AfterMoveWait::End => root.end_voice(false, cx),
                                AfterMoveWait::Nothing => {}
                            }
                        });
                    })
                    .detach();
                } else if let Some(delay) = retry {
                    // `_handleDisconnect` (module 921747): DISCONNECTED with `willReconnect`, which pings the voice
                    // server through the gateway (op 5, module 225123), then `reconnect` after the backoff.
                    let _ = self.requests.send(Request::StreamOp {
                        op: dc_proto::op::Op::VoiceServerPing,
                        data: serde_json::Value::Null,
                    });
                    let fails = self.call.as_ref().map_or(0, |call| call.retry.fails());
                    info!(
                        ?reason,
                        fails,
                        delay_ms = delay.as_millis() as u64,
                        "voice connection lost; scheduling reconnect"
                    );
                    self.schedule_voice_retry(generation, delay, cx);
                }
            }
            other => {
                self.on_video_event(&other);
            }
        }
        if sync_idle {
            self.sync_dm_call_idle_timer(cx);
        }
        self.sync_qos();
        cx.notify();
    }

    /// The reconnect of connection `generation` after `delay`: on the stored endpoint and token, unless the call
    /// reconnected, ended or was replaced meanwhile. A system event can run it sooner ([`Self::voice_system_event`]).
    fn schedule_voice_retry(
        &mut self,
        generation: u64,
        delay: std::time::Duration,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |root, cx| root.retry_voice_now(generation, cx));
        })
        .detach();
    }

    fn retry_voice_now(&mut self, generation: u64, cx: &mut Context<Self>) {
        let call = self
            .call
            .as_ref()
            .map(|call| (call.started, call.connected, call.generation));
        if after_failed_wait(call, generation) == AfterFailedWait::Restart {
            self.restart_call(false, cx);
            self.maybe_connect_voice();
        }
    }

    /// A system event (`system_events`, or the window becoming active): the gateway hears it, and so does the call
    /// (`expeditedHeartbeat` or `resetBackoff` of its RTC connection). A reconnect that waits on its backoff runs
    /// now when the event resets the backoff.
    pub(super) fn system_event(&mut self, event: dc_gateway::SystemEvent, cx: &mut Context<Self>) {
        let _ = self.requests.send(Request::System(event));
        match event {
            dc_gateway::SystemEvent::NetworkOffline => self.vv.notices.no_network = true,
            dc_gateway::SystemEvent::NetworkOnline => self.vv.notices.no_network = false,
            _ => {}
        }
        if matches!(
            event,
            dc_gateway::SystemEvent::NetworkOnline | dc_gateway::SystemEvent::PowerResumed
        ) {
            let _ = self
                .requests
                .send(Request::Spotify(crate::spotify::Command::SystemWake));
        }
        self.voice_system_event(event, cx);
    }

    fn voice_system_event(&mut self, event: dc_gateway::SystemEvent, cx: &mut Context<Self>) {
        let voice = match event {
            dc_gateway::SystemEvent::NetworkOnline => dc_voice::SystemEvent::NetworkOnline,
            dc_gateway::SystemEvent::NetworkOffline => dc_voice::SystemEvent::NetworkOffline,
            dc_gateway::SystemEvent::PowerResumed => dc_voice::SystemEvent::PowerResumed,
            dc_gateway::SystemEvent::AppActive => dc_voice::SystemEvent::AppActive,
        };
        let Some(call) = self.call.as_mut() else {
            return;
        };
        // A connection runs from its start until its `Disconnected` (then it waits on the reconnect backoff).
        if call.started && call.rtc_state != dc_voice::RtcState::Disconnected {
            call.controls.system_event(voice);
            return;
        }
        // Between connections: `resetBackoff` cuts the wait short.
        let resets = voice.expedite().is_none_or(|(_, reset)| reset);
        if resets && call.retry.reset() {
            info!(?voice, "voice reconnect backoff reset; reconnecting now");
            let generation = call.generation;
            self.retry_voice_now(generation, cx);
        }
    }

    /// `CONNECTION_CLOSED` (the gateway's `_reset`): module 495867 destroys the RTC connection and forgets the voice
    /// server. The channel stays selected; the next READY sends the voice state again, within the rejoin cutoff.
    pub(super) fn voice_gateway_reset(&mut self, cx: &mut Context<Self>) {
        let Some(call) = self.call.as_mut() else {
            return;
        };
        info!("voice: gateway session reset; the voice connection ends");
        call.controls.disconnect();
        call.started = false;
        call.connected = false;
        call.rtc_state = dc_voice::RtcState::Disconnected;
        self.stores.voice_server = None;
        self.speaking.clear();
        self.sync_qos();
        cx.notify();
    }

    /// `rtcConnectionJoinSounds` (experiment `2026-09-voice-connect-feedback`, variations 1 and 2).
    fn rtc_join_sounds(&self) -> bool {
        super::voice_sounds::rtc_join_sounds(&self.stores.experiments)
    }

    /// The channel as join and leave sounds see it: its kind, and whether it is the server's AFK channel.
    fn room(&self, guild: Id, channel: Id) -> super::voice_sounds::Room {
        let kind = self
            .stores
            .guilds
            .iter()
            .filter(|candidate| candidate.id == guild)
            .flat_map(|guild| guild.channels.iter())
            .find(|candidate| candidate.id == channel)
            .map_or(2, |candidate| match candidate.kind {
                dc_state::ChannelKind::Text => 0,
                dc_state::ChannelKind::Voice => 2,
                dc_state::ChannelKind::Category => 4,
                dc_state::ChannelKind::Other(kind) => kind,
            });
        super::voice_sounds::Room {
            kind,
            is_afk: self.stores.afk_channels.get(&guild) == Some(&channel),
        }
    }

    /// Stage channels (`GUILD_STAGE_VOICE`, channel type 13) suppress E2EE / DAVE privacy chrome (`259374`).
    pub(super) fn is_stage_voice_channel(&self, guild: Id, channel: Id) -> bool {
        guild != 0 && self.room(guild, channel).kind == 13
    }

    /// Who else the voice states place in the channel of the call; none outside a call.
    pub(super) fn others_in_call(&self) -> Option<Vec<Id>> {
        let call = self.call.as_ref()?;
        let me = self.stores.current_user.as_ref().map(|user| user.id);
        Some(
            self.stores
                .voice_members(call.guild, call.channel)
                .into_iter()
                .map(|state| state.user_id)
                .filter(|user| Some(*user) != me)
                .collect(),
        )
    }

    /// Who in the channel of the call goes live (`self_stream`), us included; none outside a call.
    pub(super) fn streamers_in_call(&self) -> Option<Vec<Id>> {
        let call = self.call.as_ref()?;
        Some(
            self.stores
                .voice_members(call.guild, call.channel)
                .into_iter()
                .filter(|state| state.self_stream)
                .map(|state| state.user_id)
                .collect(),
        )
    }

    /// After a `VOICE_STATE_UPDATE` reached the stores: the server moved us (`Su`), or someone joined or left the
    /// channel (`SE` without the rtc experiment). `before` is who was in the channel before the update.
    pub(super) fn after_voice_state(
        &mut self,
        before: Option<Vec<Id>>,
        streams_before: Option<Vec<Id>>,
        data: &serde_json::Value,
    ) {
        let parse =
            |value: &serde_json::Value| value.as_str().and_then(|text| text.parse::<Id>().ok());
        let (Some(me), Some(call)) = (
            self.stores.current_user.as_ref().map(|user| user.id),
            self.call.as_ref(),
        ) else {
            return;
        };
        let (guild, channel) = (call.guild, call.channel);
        let user = parse(&data["user_id"]);
        if user == Some(me) {
            let to = parse(&data["channel_id"]);
            if parse(&data["guild_id"]) == Some(guild)
                && let Some(to) = to.filter(|_| super::voice_sounds::was_moved(channel, to))
            {
                // Module 754712 turns video off when this session's voice state names another channel.
                let mut had_camera = false;
                if let Some(call) = self.call.as_mut() {
                    call.channel = to;
                    call.tracker = Default::default();
                    if call.controls.camera_wanted() {
                        call.controls.set_camera(None);
                    }
                    had_camera = std::mem::take(&mut call.camera);
                }
                if had_camera {
                    self.send_voice_state(guild, Some(to));
                }
                self.video.clear_watched_owners();
                crate::sounds::play_event("user_moved");
                return;
            }
        }
        // `stream_started` and `stream_ended` come first in `SE`, before the join and leave sounds.
        if let (Some(before), Some(after)) = (streams_before, self.streamers_in_call()) {
            let held: Vec<Id> = self.video.held_owners();
            let sound = super::voice_sounds::stream_sound(
                self.room(guild, channel),
                me,
                &before,
                &after,
                &held,
            );
            self.video.prune_watched_owners(&after);
            if let Some(sound) = sound {
                crate::sounds::play_event(sound);
                return;
            }
        }
        if user == Some(me) {
            return;
        }
        self.vc_narrator_on_voice_update(before.as_deref(), data);
        if self.rtc_join_sounds() {
            return;
        }
        let (Some(before), Some(after)) = (before, self.others_in_call()) else {
            return;
        };
        if let Some(sound) =
            super::voice_sounds::count_sound(self.room(guild, channel), before.len(), after.len())
        {
            crate::sounds::play_event(sound);
        }
    }

    /// `SE` with the experiment: the media connection's own list of who is in the call.
    fn rtc_step(&mut self) {
        if !self.rtc_join_sounds() {
            return;
        }
        let Some((guild, channel)) = self.call.as_ref().map(|call| (call.guild, call.channel))
        else {
            return;
        };
        let room = self.room(guild, channel);
        let in_channel = self.others_in_call().unwrap_or_default();
        if let Some(call) = self.call.as_mut() {
            let users = call.rtc_users.clone();
            if let Some(sound) = call.tracker.step(room, call.connected, &users, &in_channel) {
                crate::sounds::play_event(sound);
            }
        }
    }

    /// `wrapper_9U6LUN`: connection state, where, the call buttons, and the camera, screen, activity and soundboard
    /// row. Measured in `design/dom/channel/voice-connected-darker-cozy.json`.
    pub(super) fn voice_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let call = self.call.as_ref()?;
        // A DM call has no guild: the panel's second line is the DM's name (module 289287 `channel_9U6LUN`).
        let guild = self.stores.guild(call.guild);
        if guild.is_none() && call.guild != 0 {
            return None;
        }
        let channel = if call.guild == 0 {
            self.stores
                .private_channels
                .iter()
                .find(|known| known.id == call.channel)
                .map(|known| self.private_channel_name(known))
                .unwrap_or_default()
        } else {
            guild
                .and_then(|guild| {
                    guild
                        .channels
                        .iter()
                        .find(|channel| channel.id == call.channel)
                })
                .map(|channel| channel.name.clone())
                .unwrap_or_default()
        };
        let camera_on = call.camera;
        let stage = guild.is_some_and(|guild| {
            guild.channels.iter().any(|known| {
                known.id == call.channel && known.kind == dc_state::ChannelKind::Other(13)
            })
        });
        let own_stream = self.own_stream();
        // `getStatus(state, video)` of module 917592.
        let state = if call.connected {
            dc_voice::RtcState::RtcConnected
        } else {
            call.rtc_state
        };
        let (status_key, status_color) = super::voice_panel::rtc_status(state, camera_on);
        let status = dc_intl::t(status_key);
        let quality = call.stats.quality(call.connected);
        let last_ping = call.stats.last();
        let (guild_id, channel_id) = (call.guild, call.channel);
        let noise_on = self.noise_cancellation();
        let noise_open = self.panel.popout == Some(Popout::Noise);
        let round_box = |id: &'static str| {
            div()
                .id(id)
                .size(px(32.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|style| style.bg(color("--interactive-background-hover")))
        };
        let density = self.ui_density();
        let action_h = density.voice_action_button_height();
        // `.buttonColor_9U6LUN` of a colour theme takes the place of the button's own fill, green and open included.
        let wide_covers = |id: &'static str| {
            super::settings::client_theme::wide_button_covers(8., id)
                .into_iter()
                .flatten()
        };
        let wide_box = |id: &'static str| {
            div()
                .id(id)
                .group(id)
                .relative()
                .w_full()
                .h(px(action_h))
                .rounded(px(8.))
                .border_1()
                .border_color(color("--control-secondary-border-default"))
                .bg(color("--control-secondary-background-default"))
                .children(wide_covers(id))
                .flex()
                .items_center()
                .justify_center()
        };
        let wide_active_box = |id: &'static str| {
            div()
                .id(id)
                .group(id)
                .relative()
                .w_full()
                .h(px(action_h))
                .rounded(px(8.))
                .border_1()
                .border_color(gpui::rgba(0x00854520))
                .bg(gpui::rgba(0x00854520))
                .children(wide_covers(id))
                .flex()
                .items_center()
                .justify_center()
        };
        let wide = |id: &'static str, lottie: &str, anim: Anim, state: Option<&'static str>| {
            wide_box(id).child(lottie_icon::icon(
                lottie,
                anim,
                state,
                20.,
                color("--control-secondary-text-default"),
            ))
        };
        let wide_active =
            |id: &'static str, lottie: &str, anim: Anim, state: Option<&'static str>| {
                wide_active_box(id).child(lottie_icon::icon(
                    lottie,
                    anim,
                    state,
                    20.,
                    color("--text-feedback-positive"),
                ))
            };
        let panel_id = |name: &str| format!("panel-{name}-{channel_id}");
        let (camera_id, screen_id, activity_id, soundboard_id, noise_id, disconnect_id) = (
            panel_id("camera"),
            panel_id("screen"),
            panel_id("activity"),
            panel_id("soundboard"),
            panel_id("noise"),
            panel_id("disconnect"),
        );
        let ping = div()
            .id("voice-ping")
            .size(px(32.))
            .rounded(px(8.))
            .bg(color(quality.background()))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_panel_popout(Popout::Connection(Tab::Connection), cx);
            }))
            .child(super::icon(quality.glyph(), 18., quality.text()));
        let ping: AnyElement = match last_ping {
            Some(ms) if !matches!(self.panel.popout, Some(Popout::Connection(_))) => self
                .with_tip(
                    "voice-ping-tip",
                    Tip::body(Body::Text(format!("{ms:.0} ms").into()), Side::Top),
                    ping,
                    cx,
                )
                .into_any_element(),
            _ => ping.into_any_element(),
        };
        let noise = round_box("voice-krisp")
            .when(noise_open, |this| {
                this.bg(color("--interactive-background-selected"))
            })
            .on_hover(lottie_hover(noise_id.clone(), cx))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_panel_popout(Popout::Noise, cx)))
            .child(lottie_icon::icon(
                &noise_id,
                Anim::NoiseSuppression,
                Some(if noise_on { "disable" } else { "enable" }),
                20.,
                color(if lottie_icon::hovered(&noise_id) || noise_open {
                    "--interactive-text-hover"
                } else {
                    "--text-subtle"
                }),
            ));
        let noise: AnyElement = if noise_open {
            noise.into_any_element()
        } else {
            self.with_tip(
                "voice-krisp-tip",
                Tip::text(dc_intl::tr("Noise Suppression powered by DPDFNet"), Side::Top),
                noise,
                cx,
            )
            .into_any_element()
        };
        let disconnect = self.with_tip(
            "voice-disconnect-tip",
            Tip::text(dc_intl::tr("Disconnect"), Side::Top),
            // `Tn` of module 596339: `useDisconnectLottie`, its events on the button.
            round_box("voice-disconnect")
                .child(lottie_icon::icon(
                    &disconnect_id,
                    Anim::Disconnect,
                    None,
                    20.,
                    color("--text-subtle"),
                ))
                .on_hover(lottie_hover(disconnect_id.clone(), cx))
                .on_click(cx.listener(|this, _, _, cx| this.disconnect_from_call(cx))),
            cx,
        );
        let camera_button = if camera_on {
            wide_active("voice-camera", &camera_id, Anim::Camera, Some("disable"))
        } else {
            wide("voice-camera", &camera_id, Anim::Camera, Some("enable"))
        }
        .child(self.anchor_probe("voice-camera"))
        .on_hover(lottie_hover(camera_id.clone(), cx))
        .cursor_pointer()
        .on_mouse_up(
            gpui::MouseButton::Right,
            cx.listener(|this, _, _, cx| this.voice_panel_camera_menu(cx)),
        )
        .on_click(cx.listener(|this, _, _, cx| this.voice_camera_clicked(cx)));
        let camera: AnyElement = if self.panel.popout == Some(Popout::Camera) {
            camera_button.into_any_element()
        } else {
            self.with_tip(
                "voice-camera-tip",
                Tip::text(
                    dc_intl::tr(if camera_on {
                        "Turn Off Camera"
                    } else {
                        "Turn On Camera"
                    }),
                    Side::Top,
                ),
                camera_button,
                cx,
            )
            .into_any_element()
        };
        let screen_menu_open = self.panel.popout == Some(Popout::ManageStreams);
        let screen_button = if own_stream.is_some() {
            wide_active(
                "voice-screen",
                &screen_id,
                Anim::ScreenShare,
                Some("disable"),
            )
        } else {
            wide(
                "voice-screen",
                &screen_id,
                Anim::ScreenShare,
                Some("enable"),
            )
        }
        .child(self.anchor_probe("voice-screen"))
        .on_hover(lottie_hover(screen_id.clone(), cx))
        .cursor_pointer()
        .on_click(cx.listener(|this, _, _, cx| this.voice_panel_screen_clicked(cx)));
        let screen: AnyElement = if screen_menu_open {
            screen_button.into_any_element()
        } else {
            self.with_tip(
                "voice-screen-tip",
                Tip::text(dc_intl::tr("Share Your Screen"), Side::Top),
                screen_button,
                cx,
            )
            .into_any_element()
        };
        let activity = self.with_tip(
            "voice-activity-tip",
            Tip::text(dc_intl::tr("Start An Activity"), Side::Top),
            if self.activities.running.is_some() {
                // `greyButtonActive`: green while this session is in an activity.
                wide_active("voice-activity", &activity_id, Anim::Activity, None)
            } else {
                wide("voice-activity", &activity_id, Anim::Activity, None)
            }
            .on_hover(lottie_hover(activity_id.clone(), cx))
            .cursor_pointer()
            .on_click({
                // `onClick: () => { A(), ... }`: the `click` marker.
                let id = activity_id.clone();
                cx.listener(move |this, _, window, cx| {
                    lottie_icon::click(&id);
                    this.voice_activity_clicked(window, cx);
                })
            }),
            cx,
        );
        // `greyButtonActive` while the picker is open, `disabled` (opacity .3) under a server mute, suppression or deafening.
        let soundboard_reason = self.soundboard_disabled();
        let soundboard_open = self.panel.popout == Some(Popout::Soundboard);
        // Module 596339's panel button plays the soundboard marker on every click and both hover halves always.
        let soundboard = wide("voice-soundboard", &soundboard_id, Anim::Soundboard, None)
            .on_hover(lottie_hover(soundboard_id.clone(), cx))
            .when(soundboard_open, |this| {
                this.bg(color("--background-mod-strong"))
            })
            .when(soundboard_reason.is_some(), |this| this.opacity(0.3))
            .when(soundboard_reason.is_none(), |this| {
                let id = soundboard_id.clone();
                this.cursor_pointer()
                    .on_mouse_up(
                        gpui::MouseButton::Right,
                        cx.listener(|this, event: &gpui::MouseUpEvent, _, cx| {
                            this.open_soundboard_button_menu(event.position, cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        lottie_icon::click(&id);
                        this.toggle_soundboard(window, cx);
                    }))
            });
        let soundboard: AnyElement = if soundboard_open {
            soundboard.into_any_element()
        } else {
            self.with_tip(
                "voice-soundboard-tip",
                Tip::text(
                    dc_intl::tr(soundboard_reason.unwrap_or("Open Soundboard")),
                    Side::Top,
                ),
                soundboard,
                cx,
            )
            .into_any_element()
        };
        // Module 483364 chooses the game card before stream metadata; they are one panel.
        let stream_row = own_stream
            .as_ref()
            .filter(|_| self.panel_running_game().is_none())
            .map(|info| {
                // Module 483364 `nk`: the title over the quality line, the icon of module 118277 at the left.
                let (name, sanitized) = stream_titles(info.name.as_deref());
                let quality = self
                    .own_started()
                    .and_then(|started| stream_quality_line(started.quality.0, started.quality.1));
                let stop = self.with_tip(
                    "voice-stream-stop-tip",
                    Tip::text(dc_intl::tr("Stop Streaming"), Side::Top),
                    div()
                        .id("voice-stream-stop")
                        .size(px(32.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|style| style.bg(color("--interactive-background-hover")))
                        .on_click(cx.listener(|this, _, _, cx| this.stream_stop(cx)))
                        .child(super::icon(
                            "voice_stream_stop",
                            20.,
                            "--interactive-text-default",
                        )),
                    cx,
                );
                let icon_box = div()
                    .relative()
                    .size(px(32.))
                    .flex_none()
                    // `icon_Yjv1d0`: the source's icon, or the first letter of the title without punctuation on a
                    // colour hashed from that same text (module 118277).
                    .child(match info.icon.clone() {
                        Some(image) => img(image).size(px(32.)).rounded(px(4.)).into_any_element(),
                        None => div()
                            .size(px(32.))
                            .rounded(px(4.))
                            .flex()
                            .items_start()
                            .justify_center()
                            .bg(gpui::rgb(source_color(&sanitized)))
                            .text_size(px(16.))
                            .line_height(px(34.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(color("--white"))
                            .child(source_letter(&sanitized))
                            .into_any_element(),
                    })
                    // `svg-mask-status-screenshare`: the badge's corner is cut out of the icon.
                    .child(
                        div()
                            .absolute()
                            .left(px(16.))
                            .top(px(19.))
                            .w(px(16.))
                            .h(px(13.))
                            .rounded_tl(px(4.))
                            .when_some(super::settings::client_theme::panel_fill(), |cut, fill| {
                                cut.bg(fill)
                            })
                            .children(super::settings::client_theme::panel_corner_cover(4.)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(19.))
                            .top(px(20.))
                            .child(super::icon("voice_member_camera", 14., "--text-strong")),
                    );
                let icon_cell = self.whos_watching_icon(Some(&info.viewer_ids), icon_box, cx);
                let whos_watching = self.whos_watching_panel(&info.viewer_ids, cx);
                let row = div()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon_cell)
                    .child(
                        // `info_8eCwJY`: a column, the title then `perksDemoContainer_8eCwJY` (1px down, the 12px
                        // `PREMIUM_TIER_2` wheel, 2px, `footnote/semibold` in `--premium-nitro-pink-text`).
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(16.))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(color("--text-strong"))
                                    .child(name),
                            )
                            .children(quality.map(|quality| {
                                div()
                                    .mt(px(1.))
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .child(
                                        img(super::go_live::nitro_ribbon_icon())
                                            .flex_none()
                                            .size(px(12.)),
                                    )
                                    .child(
                                        div()
                                            .ml(px(2.))
                                            .text_size(px(10.))
                                            .line_height(px(12.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--premium-nitro-pink-text"))
                                            .child(quality),
                                    )
                            })),
                    )
                    .child(stop);
                div()
                    .ml(px(-1.))
                    .p(px(12.))
                    .when_some(super::settings::client_theme::panel_fill(), |row, fill| {
                        row.bg(fill)
                    })
                    .border_b_1()
                    .border_color(color("--background-mod-subtle"))
                    .child(row)
                    .children(whos_watching)
            });
        // Not in the pinned client: CallTimer (`plugin_hooks/call_timer.rs`). Keep the official
        // 32px connection row height (`.connection_9U6LUN` in 593586) unless the plugin adds its line.
        let call_timer = self.call_timer_connection();
        let has_call_timer = call_timer.is_some();
        Some(
            div()
                .flex()
                .flex_col()
                .children(stream_row)
                .child(
                    div()
                        // `wrapper_9U6LUN`: a pixel into the panel's border on the left.
                        .ml(px(-1.))
                        .p(px(density.panels_padding()))
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .border_b_1()
                        .border_color(color("--background-mod-subtle"))
                        .child(
                            div()
                                .when(!has_call_timer, |d| d.h(px(32.)))
                                .when(has_call_timer, |d| d.min_h(px(32.)))
                                .flex()
                                .items_center()
                                .child(ping)
                                .child(
                                    div()
                                        .ml(px(8.))
                                        .flex_1()
                                        .min_w(px(0.))
                                        .flex()
                                        .flex_col()
                                        // `hoverRoll_Dq3ch1`: over the words, the state gives way to Voice Details.
                                        .child(
                                            div()
                                                .id("voice-status")
                                                .group("voice-status")
                                                .relative()
                                                // `labelWrapper_4LJE6I`: `overflow: hidden`.
                                                .overflow_hidden()
                                                .h(px(20.))
                                                .cursor_pointer()
                                                .text_size(px(16.))
                                                .line_height(px(20.))
                                                .font_weight(FontWeight(500.))
                                                .text_color(color(status_color))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.toggle_panel_popout(
                                                        Popout::Connection(Tab::Connection),
                                                        cx,
                                                    );
                                                }))
                                                // `.default_Dq3ch1, .hovered_Dq3ch1`: `display: block; width: 100%;
                                                // white-space: nowrap; overflow: hidden; text-overflow: ellipsis`,
                                                // so a long state ("Ses Bağlantısı Kuruldu") ends in an ellipsis
                                                // instead of wrapping onto the channel line.
                                                .child(
                                                    div()
                                                        .w_full()
                                                        .truncate()
                                                        .group_hover("voice-status", |style| {
                                                            style.opacity(0.)
                                                        })
                                                        .child(status),
                                                )
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .top_0()
                                                        .left_0()
                                                        .w_full()
                                                        .truncate()
                                                        .opacity(0.)
                                                        .group_hover("voice-status", |style| {
                                                            style.opacity(1.)
                                                        })
                                                        .underline()
                                                        .child(if camera_on {
                                                            dc_intl::tr("Video Details")
                                                        } else {
                                                            dc_intl::tr("Voice Details")
                                                        }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id("voice-panel-channel")
                                                .cursor_pointer()
                                                // `channel_9U6LUN` around a `body-xs/medium` text with
                                                // `lineClamp: 1`: one line, cut with an ellipsis.
                                                .truncate()
                                                .text_size(px(12.))
                                                .line_height(px(16.))
                                                .text_color(color("--text-subtle"))
                                                .hover(|style| style.underline())
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.panel_channel_clicked(
                                                        guild_id, channel_id, cx,
                                                    );
                                                }))
                                                // `onContextMenu` of the channel link: the `rtc-channel` menu
                                                // (module 576701).
                                                .on_mouse_down(
                                                    gpui::MouseButton::Right,
                                                    cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                                        this.open_rtc_channel_menu(
                                                            guild_id,
                                                            channel_id,
                                                            event.position,
                                                            cx,
                                                        );
                                                        cx.stop_propagation();
                                                    }),
                                                )
                                                .child(crate::emoji_font::name(match guild {
                                                    Some(guild) => {
                                                        format!("{channel} / {}", guild.name)
                                                    }
                                                    None => channel.clone(),
                                                })),
                                        )
                                        // Not in the pinned client: CallTimer (`plugin_hooks/call_timer.rs`).
                                        .children(call_timer),
                                )
                                .child(
                                    div()
                                        .ml(px(10.))
                                        .flex()
                                        .gap(px(4.))
                                        .child(noise)
                                        .child(disconnect),
                                ),
                        )
                        // Show Voice Users: the channel's people under the connection row (module 596339 `TB`).
                        .children(self.rtc_voice_users(guild_id, channel_id, cx))
                        // A Stage's panel has no camera, screen, activity or soundboard row (stage-ann/stage-live).
                        .children((!stage).then(|| {
                            div()
                                .flex()
                                .gap(px(density.space_xs()))
                                .child(div().flex_1().child(camera))
                                .child(div().flex_1().child(screen))
                                .child(div().flex_1().child(activity))
                                .children(
                                    self.can_use_soundboard()
                                        .then(|| div().flex_1().child(soundboard)),
                                )
                        }))
                        .children(self.vc_panel_settings_section(cx)),
                )
                .into_any_element(),
        )
    }

    /// Under a voice channel's members, the activities running in it (`EMBEDDED_ACTIVITY_UPDATE_V2`): the app's icon
    /// and name, and Join, or Leave when this session is in it. The official row has no capture, so this one keeps to
    /// the member rows' 32px and type (DOM.md has none for activities).
    pub(super) fn voice_activity_rows(
        &self,
        guild: Id,
        channel: Id,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let in_call = self
            .call
            .as_ref()
            .is_some_and(|call| call.channel == channel);
        self.activities
            .in_channel(channel)
            .into_iter()
            .enumerate()
            .map(|(index, instance)| {
                let app = instance.application_id.clone();
                let mine = self
                    .activities
                    .running
                    .as_ref()
                    .is_some_and(|running| running.launch_id == instance.launch_id);
                let name = self
                    .activities
                    .names
                    .get(&app)
                    .cloned()
                    .unwrap_or_else(|| dc_intl::tr("Activity").to_owned());
                let picture = self.images.get(&format!("shelf-icon:{app}")).cloned();
                let people = instance.participants.len();
                let label = if mine {
                    dc_intl::tr("Leave")
                } else {
                    dc_intl::tr("Join")
                };
                let tone = if mine {
                    "--control-critical-primary-background-default"
                } else {
                    "--control-primary-background-default"
                };
                div()
                    .flex_none()
                    .h(px(32.))
                    .pl(px(44.))
                    .pr(px(17.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(24.))
                            .rounded(px(6.))
                            .overflow_hidden()
                            .children(
                                picture.map(|picture| img(picture).size(px(24.)).rounded(px(6.))),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(14.))
                            .line_height(px(18.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--channels-default"))
                            .child(format!("{name} ({people})")),
                    )
                    .when(mine || in_call, |this| {
                        this.child(
                            div()
                                .id(gpui::SharedString::from(format!("activity-row-{index}")))
                                .h(px(20.))
                                .px(px(8.))
                                .rounded(px(4.))
                                .bg(color(tone))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight(600.))
                                .text_color(gpui::rgba(0xffffffff))
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if mine {
                                        this.leave_activity_by_hand(cx);
                                    } else {
                                        this.launch_activity_at(guild, channel, &app, cx);
                                    }
                                })),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }

    /// The voice user list of module 588224, under the sidebar row or (`popout`) in the call header's Participants
    /// popout (module 195007), where the scroller's own padding replaces the row's indent.
    pub(super) fn voice_members_in(
        &self,
        guild: Id,
        channel: Id,
        popout: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.voice_members_filtered(guild, channel, popout, false, cx)
    }

    /// Stage channel sidebar rows (module 588224): un-suppressed speakers plus the `"N listening"` audience row
    /// (`audienceContainer_xIeVT2`).
    pub(super) fn stage_members_and_audience(
        &self,
        guild: Id,
        channel: Id,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        if collapsed {
            out.extend(self.voice_members_collapsed(guild, channel, true, cx));
        } else {
            out.extend(self.voice_members_filtered(guild, channel, false, true, cx));
        }
        let audience = self.stage_audience(guild, channel);
        if audience > 0 {
            let space_xs = self.ui_density().space_xs();
            let label = stage_listening_label(audience);
            out.push(
                div()
                    .id(gpui::SharedString::from(format!(
                        "stage-audience-{channel}"
                    )))
                    .flex_none()
                    .ml(px(28. + space_xs))
                    .mr(px(9.))
                    .pl(px(space_xs))
                    .pr(px(space_xs))
                    .mt(px(4.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(24.))
                            .rounded_full()
                            .bg(crate::ui::settings::client_theme::solid("--background-base-lowest"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(super::icon("headphones", 16., "--channels-default")),
                    )
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .font_weight(FontWeight(500.))
                            .text_color(color("--text-muted"))
                            .child(label),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    /// How many people of a Stage only listen.
    fn stage_audience(&self, guild: Id, channel: Id) -> usize {
        self.stores
            .voice_members(guild, channel)
            .iter()
            .filter(|state| state.suppress || state.request_to_speak_timestamp.is_some())
            .count()
    }

    /// The rows under a voice or Stage channel of the channel list: who is in it, what runs in it and the invite row.
    /// With `near`, the span of the list to build measured from the first row's top, the people outside it are left
    /// out (`voice_member_rows`).
    pub(super) fn voice_rows(
        &self,
        guild: Id,
        row: &dc_state::Channel,
        collapsed: bool,
        near: Option<(f32, f32)>,
        grid: Grid,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if row.kind != dc_state::ChannelKind::Voice {
            return self.stage_members_and_audience(guild, row.id, collapsed, cx);
        }
        // Hide Names collapses the channel (`CollapsedVoiceChannelStore`) into an overlapping avatar strip (up to 6
        // avatars + `+N` overflow pill, module 588224 `collapsed: true`).
        let mut rows: Vec<AnyElement> = if collapsed {
            self.voice_members_collapsed(guild, row.id, false, cx)
                .into_iter()
                .collect()
        } else {
            self.voice_member_rows(guild, row.id, near, grid, cx)
        };
        rows.extend(self.voice_activity_rows(guild, row.id, cx));
        if !collapsed {
            rows.extend(self.voice_invite_row(guild, row.id, cx));
        }
        rows
    }

    /// The height of [`Self::voice_rows`] with nobody left out; none when there is no row.
    pub(super) fn voice_rows_height(
        &self,
        guild: Id,
        row: &dc_state::Channel,
        collapsed: bool,
        grid: Grid,
    ) -> Option<f32> {
        let stage = row.kind != dc_state::ChannelKind::Voice;
        let people = self.shown_voice_members(guild, row.id, stage).len();
        let mut heights = Vec::new();
        if people > 0 {
            heights.push(if collapsed {
                grid.snap(COLLAPSED_ROW_H)
            } else {
                grid.snap(VOICE_MEMBER_ROW_H) * people as f32
            });
        }
        if stage {
            if self.stage_audience(guild, row.id) > 0 {
                // `mt(4)` and the 24px row.
                heights.push(grid.snap(4.) + grid.snap(24.));
            }
        } else {
            let activities = self.activities.in_channel(row.id).len();
            if activities > 0 {
                heights.push(grid.snap(32.) * activities as f32);
            }
            if !collapsed {
                heights.extend(self.voice_invite_row_height(guild, row.id));
            }
        }
        (!heights.is_empty()).then(|| heights.iter().sum())
    }

    /// Whether a voice member should display the green speaking ring: suppresses the ring when their
    /// mic is muted/suppressed, or when this client muted them locally or set their volume to 0%.
    pub(super) fn voice_member_speaking(&self, state: &dc_state::VoiceState) -> bool {
        let is_me = self
            .stores
            .current_user
            .as_ref()
            .is_some_and(|me| me.id == state.user_id);
        should_show_speaking_ring(
            self.speaking.contains(&state.user_id),
            state,
            is_me,
            self.engine_mute(),
            self.context.mix.get(&state.user_id).copied(),
        )
    }

    /// Whether a voice member should display the soundboard activity ring (suppressed if their soundboard is muted).
    pub(super) fn voice_member_soundboard_playing(&self, user: Id) -> bool {
        self.soundboard.user_playing(user) && !self.context.soundboard_muted.contains(&user)
    }

    /// Compact overlapping avatar strip shown when `Hide Names` is enabled (`CollapsedVoiceChannelStore`,
    /// module 588224 `collapsed: true`, `collapsedMax: 6`, Phoenix `vu-collapsed`).
    pub(super) fn voice_members_collapsed(
        &self,
        guild: Id,
        channel: Id,
        stage_speakers_only: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let members = self.sorted_voice_members(guild, channel, stage_speakers_only);
        if members.is_empty() {
            return None;
        }
        const COLLAPSED_MAX: usize = 6;
        let scope = (guild != 0).then_some(guild);
        let (shown, overflow) = super::voice_badge::stack_counts_for(members.len(), COLLAPSED_MAX);
        let mut stack = div()
            .id(gpui::SharedString::from(format!("vu-collapsed-{channel}")))
            .parity("vu-collapsed")
            .flex_none()
            .h(px(COLLAPSED_ROW_H))
            .pl(px(44.))
            .pr(px(17.))
            .py(px(2.))
            .flex()
            .items_center();
        for (index, state) in members.into_iter().take(shown).enumerate() {
            let member = state.user_id;
            let user = self.voice_user_identity(scope, member);
            let display_name = scope
                .and_then(|id| self.stores.members.get(id, member))
                .and_then(|m| m.shown_nick().map(str::to_owned))
                .unwrap_or_else(|| user.display_name().to_owned());
            let (key, url) = self.guild_avatar_source_in(&user, scope);
            let avatar = self.images.get(&key).cloned();
            if avatar.is_none() {
                self.want_image(key, url, cx);
            }
            let speaking = self.voice_member_speaking(state)
                || self.voice_member_soundboard_playing(member);
            let anchor_key = gpui::SharedString::from(format!("vu-collapsed-{channel}-{member}"));
            let ring_color = if speaking {
                "--status-speaking"
            } else {
                "--background-base-lowest"
            };
            let chip = div()
                .id(anchor_key.clone())
                .cursor_pointer()
                .size(px(24.))
                .rounded_full()
                .overflow_hidden()
                .border_2()
                .border_color(color(ring_color))
                .bg(color("--background-mod-subtle"))
                .children(avatar.map(|picture| img(picture).size_full().rounded_full()))
                .on_mouse_up(
                    gpui::MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                        this.voice_hover_dismiss(cx);
                        if stage_speakers_only {
                            this.context_stage_tile();
                        } else {
                            this.context_voice_row();
                        }
                        this.open_context_menu(
                            super::context_menu::Target::User {
                                user: member,
                                guild: scope,
                            },
                            event.position,
                            cx,
                        );
                        cx.stop_propagation();
                    }),
                )
                .on_click(cx.listener({
                    let anchor_key = anchor_key.clone();
                    move |this, _, _, cx| {
                        this.voice_hover_dismiss(cx);
                        let anchor = this.tip_anchors.borrow().get(&anchor_key).copied();
                        if let Some(anchor) = anchor {
                            this.open_profile(member, anchor, false, cx);
                        }
                    }
                }));
            let wrapped = if display_name.is_empty() {
                div()
                    .when(index > 0, |d| d.ml(px(-8.)))
                    .child(chip.relative().child(self.anchor_probe(anchor_key)))
            } else {
                div().when(index > 0, |d| d.ml(px(-8.))).child(
                    self.with_tip(
                        anchor_key,
                        super::tooltip::Tip::body(
                            super::tooltip::Body::Text(gpui::SharedString::from(display_name)),
                            super::tooltip::Side::Top,
                        )
                        .after(150),
                        chip,
                        cx,
                    ),
                )
            };
            stack = stack.child(wrapped);
        }
        if let Some(extra) = overflow {
            stack = stack.child(
                div()
                    .flex_none()
                    .ml(px(-6.))
                    .h(px(24.))
                    .min_w(px(24.))
                    .px(px(6.))
                    .rounded_full()
                    .bg(color("--background-mod-subtle"))
                    .border_2()
                    .border_color(color("--background-base-lowest"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.))
                    .line_height(px(14.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-muted"))
                    .child(super::voice_badge::avatar_stack_overflow_text(extra)),
            );
        }
        Some(stack.into_any_element())
    }

    /// The people a voice channel lists, or the speakers of a Stage, in no order.
    fn shown_voice_members(
        &self,
        guild: Id,
        channel: Id,
        stage_speakers_only: bool,
    ) -> Vec<&dc_state::VoiceState> {
        self.stores
            .voice_members(guild, channel)
            .into_iter()
            .filter(|state| !self.client_side_block_hides_voice_member(state.user_id, guild))
            .filter(|state| {
                !stage_speakers_only
                    || (!state.suppress && state.request_to_speak_timestamp.is_none())
            })
            .collect()
    }

    fn sorted_voice_members(
        &self,
        guild: Id,
        channel: Id,
        stage_speakers_only: bool,
    ) -> Vec<&dc_state::VoiceState> {
        let scope = (guild != 0).then_some(guild);
        let mut members = self.shown_voice_members(guild, channel, stage_speakers_only);
        // Module 607567 `R(e, t)`: LIVE broadcasters first (`!self_stream`), then case-insensitive display name,
        // then user id string.
        members.sort_by_cached_key(|state| {
            let name = scope
                .and_then(|id| self.stores.members.get(id, state.user_id))
                .and_then(|member| member.shown_nick().map(str::to_owned))
                .unwrap_or_else(|| {
                    let display = self
                        .voice_user_identity(scope, state.user_id)
                        .display_name()
                        .to_owned();
                    if display.is_empty() {
                        "...".to_owned()
                    } else {
                        display
                    }
                });
            super::voice_invite::order_key(state.self_stream, &name, state.user_id)
        });
        members
    }

    fn voice_members_filtered(
        &self,
        guild: Id,
        channel: Id,
        popout: bool,
        is_stage: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let members = self.sorted_voice_members(guild, channel, is_stage);
        self.voice_member_elements(guild, channel, members, popout, is_stage, cx)
    }

    /// The sidebar's voice user rows of a voice channel (module 588224), each `VOICE_MEMBER_ROW_H` high. With `near`,
    /// the span of the channel list to build measured from the first row's top, the rows outside it are left out: an
    /// empty box of their height stands for those before it and another for those after, as the list does for its far
    /// channels (`sidebar_window`).
    fn voice_member_rows(
        &self,
        guild: Id,
        channel: Id,
        near: Option<(f32, f32)>,
        grid: Grid,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut members = self.sorted_voice_members(guild, channel, false);
        let total = members.len();
        let row_h = grid.snap(VOICE_MEMBER_ROW_H);
        let (first, last) = near.map_or((0, total), |(from, to)| {
            let laid = VOICE_MEMBER_ROW_H / row_h;
            voice_member_rows_in(from * laid, to * laid, total)
        });
        members.truncate(last);
        let shown = members.split_off(first);
        let gap = |rows: usize| {
            (rows > 0).then(|| {
                div()
                    .flex_none()
                    .h(px(row_h * rows as f32))
                    .into_any_element()
            })
        };
        let mut rows = Vec::with_capacity(shown.len() + 2);
        rows.extend(gap(first));
        rows.extend(self.voice_member_elements(guild, channel, shown, false, false, cx));
        rows.extend(gap(total - last));
        rows
    }

    fn voice_member_elements(
        &self,
        guild: Id,
        channel: Id,
        members: Vec<&dc_state::VoiceState>,
        popout: bool,
        is_stage: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        const MEMBER_FLAG_IS_GUEST: u64 = 1 << 4;
        const ACTIVITY_FLAG_EMBEDDED: u64 = 1 << 8;
        let prefix = if popout {
            "voice-popout-member"
        } else {
            "voice-member"
        };
        let scope = (guild != 0).then_some(guild);
        let me = self.stores.current_user.as_ref().map(|u| u.id);
        let channel_activities = self.activities.in_channel(channel);
        members
            .into_iter()
            .map(|state| {
                let member = state.user_id;
                if !popout {
                    self.voice_hover_row_built(guild, channel, member);
                }
                let member_info = scope.and_then(|id| self.stores.members.get(id, member));
                let user = self.voice_user_identity(scope, member);
                let (key, url) = self.guild_avatar_source_in(&user, scope);
                let avatar = self.images.get(&key).cloned();
                if avatar.is_none() {
                    self.want_image(key, url, cx);
                }
                // Module 588224: `mute: isVoiceMuted() || isLocalMute`, `localMute`, `serverMute: mute`,
                // `deaf: isVoiceDeafened()`, `serverDeaf: deaf`.
                let local_mute = self.context.mix.get(&member).is_some_and(|mix| mix.1);
                let raw_marks = super::voice_marks::Marks::of(state, local_mute);
                let speaking = self.voice_member_speaking(state)
                    || self.voice_member_soundboard_playing(member);
                let self_other_client = me == Some(member)
                    && !state.session_id.is_empty()
                    && self
                        .stores
                        .session_id
                        .as_deref()
                        .is_some_and(|sid| sid != state.session_id);
                let self_connecting = me == Some(member)
                    && !self_other_client
                    && self
                        .call
                        .as_ref()
                        .is_some_and(|c| c.guild == guild && c.channel == channel && !c.connected);
                let is_guest = member_info.is_some_and(|m| (m.flags & MEMBER_FLAG_IS_GUEST) != 0);
                // Not in the pinned client: CallTimer's time by the row (`plugin_hooks/call_timer.rs`).
                let (timer_under, timer_icon) = match self.call_timer_row(member, cx) {
                    Some((true, text)) => (Some(text), None),
                    Some((false, icon)) => (None, Some(icon)),
                    None => (None, None),
                };
                // Not in the pinned client: RoleColorEverywhere's `voiceUsers`
                // (`plugin_hooks/role_color_everywhere.rs`).
                let role_look =
                    self.role_color_everywhere(super::plugin_hooks::RolePlace::VoiceUsers, member);
                let buttons_left = self.voice_member_buttons(
                    guild,
                    channel,
                    &user,
                    state,
                    super::plugin_hooks::voice_buttons::ButtonPosition::Left,
                    cx,
                );
                let buttons_right = self.voice_member_buttons(
                    guild,
                    channel,
                    &user,
                    state,
                    super::plugin_hooks::voice_buttons::ButtonPosition::Right,
                    cx,
                );
                let voice_name = self
                    .smyn_first_name(
                        &user,
                        scope,
                        super::plugin_hooks::show_me_your_name::Place::VoiceChannels,
                    )
                    .or_else(|| {
                        member_info.and_then(|member| member.shown_nick().map(str::to_owned))
                    })
                    .unwrap_or_else(|| user.display_name().to_owned());
                let voice_name = if voice_name.is_empty() {
                    "...".to_owned()
                } else {
                    voice_name
                };
                let row_selected = self.profile.as_ref().is_some_and(|p| p.user == member);
                let row_group = gpui::SharedString::from(format!("{prefix}-grp-{member}"));
                let can_drag =
                    !popout && guild != 0 && self.can_drag_voice_member(guild, channel, member);
                let drag_payload = can_drag.then(|| super::voice_drag::VoiceUserDrag {
                    guild,
                    user: member,
                    from_channel: channel,
                    label: gpui::SharedString::from(voice_name.clone()),
                    avatar: avatar.clone(),
                });
                let embedded_app_name = {
                    let uid = member.to_string();
                    channel_activities.iter().find_map(|instance| {
                        instance
                            .participants
                            .iter()
                            .any(|p| p.user_id == uid)
                            .then(|| {
                                self.activities
                                    .names
                                    .get(&instance.application_id)
                                    .cloned()
                                    .unwrap_or_else(|| dc_intl::tr("Activity").to_owned())
                            })
                    })
                };
                let watching_stream = self
                    .video_stream_of(member)
                    .is_some_and(|info| info.role == dc_voice::streams::Role::Watch);
                let game_icon = self
                    .stores
                    .presence
                    .get(member, scope)
                    .and_then(|presence| {
                        let act = presence.activities.iter().find(|a| {
                            a["type"].as_u64() == Some(0)
                                && (a["flags"].as_u64().unwrap_or(0) & ACTIVITY_FLAG_EMBEDDED) == 0
                        })?;
                        let game_name = act["name"].as_str().unwrap_or_default().to_owned();
                        let app_img = act["application_id"]
                            .as_str()
                            .and_then(|id| self.images.get(&format!("app-icon:{id}")).cloned());
                        let picture = app_img.or_else(|| {
                            let url = super::live_activity::asset_url(act, "small_image")
                                .or_else(|| super::live_activity::asset_url(act, "large_image"))?;
                            let found = self.images.get(&url).cloned();
                            if found.is_none() {
                                self.want_image(url.clone(), url, cx);
                            }
                            found
                        })?;
                        Some((picture, game_name))
                    });
                let mut right_icons: Vec<AnyElement> = Vec::new();
                let icon_with_tip = |kind: &str,
                                     label: gpui::SharedString,
                                     el: AnyElement,
                                     cx: &mut Context<Self>|
                 -> AnyElement {
                    self.with_tip(
                        format!("{prefix}-{kind}-{channel}-{member}"),
                        super::tooltip::Tip::body(
                            super::tooltip::Body::Text(label),
                            super::tooltip::Side::Top,
                        )
                        .after(200),
                        el,
                        cx,
                    )
                    .into_any_element()
                };
                if self.context.soundboard_muted.contains(&member) {
                    right_icons.push(icon_with_tip(
                        "sb-mute",
                        dc_intl::t("9bJYWN").into(),
                        super::icon("voice_soundboard_off", 16., "--channels-default")
                            .into_any_element(),
                        cx,
                    ));
                }
                for (glyph, server) in raw_marks.voice_user() {
                    let (kind, tip) = match glyph {
                        super::voice_marks::MIC_DENY | super::voice_marks::MIC_SLASH => {
                            let label = if raw_marks.server_mute {
                                dc_intl::t("uLddbQ")
                            } else if raw_marks.local_mute {
                                dc_intl::t("Q8Uzof")
                            } else {
                                dc_intl::t("tjtv3P")
                            };
                            ("mic", label)
                        }
                        _ => {
                            let label = if raw_marks.server_deaf {
                                dc_intl::t("btxSdB")
                            } else {
                                dc_intl::t("NjmiOL")
                            };
                            ("deaf", label)
                        }
                    };
                    let tone = if server {
                        "--icon-feedback-critical"
                    } else {
                        "--channels-default"
                    };
                    right_icons.push(icon_with_tip(
                        kind,
                        tip.into(),
                        super::icon(glyph, 16., tone).into_any_element(),
                        cx,
                    ));
                }
                if state.self_video {
                    let disabled = super::call_menus::video_disabled(member);
                    let (glyph, tip) = if disabled {
                        ("overlay_video_slash", dc_intl::t("PXMZ/+"))
                    } else {
                        ("voice_member_camera", dc_intl::t("FlNoSV"))
                    };
                    right_icons.push(icon_with_tip(
                        "video",
                        tip.into(),
                        super::icon(glyph, 16., "--channels-default").into_any_element(),
                        cx,
                    ));
                }
                if let Some(app_name) = embedded_app_name {
                    right_icons.push(icon_with_tip(
                        "activity",
                        app_name.into(),
                        super::icon("voice_activity", 16., "--channels-default").into_any_element(),
                        cx,
                    ));
                }
                if watching_stream {
                    right_icons.push(icon_with_tip(
                        "watching",
                        dc_intl::t("JH1SJ+").into(),
                        super::icon("clips_eye", 16., "--channels-default").into_any_element(),
                        cx,
                    ));
                }
                if let Some((picture, game_name)) = game_icon {
                    let game_el = img(picture)
                        .flex_none()
                        .size(px(16.))
                        .rounded(px(4.))
                        .object_fit(gpui::ObjectFit::Cover)
                        .into_any_element();
                    if game_name.is_empty() {
                        right_icons.push(game_el);
                    } else {
                        right_icons.push(icon_with_tip(
                            "game",
                            dc_intl::msg!("nmMsyj", game = game_name).into(),
                            game_el,
                            cx,
                        ));
                    }
                }
                if state.self_stream {
                    // `.liveIcon_YUoOxm`: 16px red notification pill, 6px horizontal padding, 11px bold uppercase LIVE.
                    right_icons.push(
                        div()
                            .flex_none()
                            .h(px(16.))
                            .px(px(6.))
                            .rounded_full()
                            .bg(color("--background-feedback-notification"))
                            .flex()
                            .items_center()
                            .text_size(px(11.))
                            .line_height(px(16.))
                            .font_weight(FontWeight(700.))
                            .text_color(gpui::rgba(0xffffffff))
                            .child(dc_intl::uppercase(dc_intl::t("dI3q4h")))
                            .into_any_element(),
                    );
                }
                if let Some(timer) = timer_icon {
                    right_icons.push(timer);
                }
                right_icons.extend(buttons_right);
                let brightens_on_hover = role_look.is_none() && !speaking && !row_selected;
                let space_xs = self.ui_density().space_xs();
                div()
                    .id(gpui::SharedString::from(format!("{prefix}-{member}")))
                    .group(row_group.clone())
                    .when_some(drag_payload, |row, drag| {
                        row.on_drag(drag, |drag, _, _, cx| Root::voice_drag_ghost(drag, cx))
                    })
                    // Official `.list_6Du7S1` (`padding-inline-start: calc(28px + var(--space-xs))`) +
                    // `.content_YUoOxm` (`padding-inline: var(--space-xs)`, `border-radius: var(--radius-sm)` = 8px).
                    .ml(px(if popout { 0. } else { 28. + space_xs }))
                    .mr(px(if popout { 0. } else { 9. }))
                    .when(self_other_client, |row| row.opacity(0.5))
                    .when(self_connecting, |row| row.opacity(0.6))
                    .on_mouse_up(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
                            // Dismiss hover popout before opening menu; pass `scope` (`None` for DM calls) and
                            // enable Stage items when opened from a Stage channel.
                            this.voice_hover_dismiss(cx);
                            if is_stage {
                                this.context_stage_tile();
                            } else {
                                this.context_voice_row();
                            }
                            this.open_context_menu(
                                super::context_menu::Target::User {
                                    user: member,
                                    guild: scope,
                                },
                                event.position,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        this.voice_hover_dismiss(cx);
                        // Module 340851 `onDoubleClick`: the second press on a streaming row watches its stream.
                        if event.click_count() >= 2
                            && this.voice_row_double_click(
                                VoiceUserTarget {
                                    guild,
                                    channel,
                                    user: member,
                                },
                                event.click_count(),
                                cx,
                            )
                        {
                            return;
                        }
                        // A left click opens the person's profile popout to the right of the row.
                        let anchor = this
                            .tip_anchors
                            .borrow()
                            .get(&gpui::SharedString::from(format!("{prefix}-{member}")))
                            .copied();
                        if let Some(anchor) = anchor {
                            this.open_profile(member, anchor, false, cx);
                        }
                    }))
                    // Module 340851: the row opens the voice user popout (772800) on hover.
                    .when(!popout, |row| {
                        row.on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                            let target = VoiceUserTarget {
                                guild,
                                channel,
                                user: member,
                            };
                            this.voice_row_hover(target, *inside, cx);
                        }))
                    })
                    .cursor_pointer()
                    .rounded(px(8.))
                    .when(row_selected, |style| {
                        style.bg(color("--interactive-background-selected"))
                    })
                    .hover(move |style| {
                        let style = style.bg(color("--interactive-background-hover"));
                        if self_other_client {
                            style.opacity(1.)
                        } else {
                            style
                        }
                    })
                    .active(|style| style.bg(color("--interactive-background-active")))
                    .relative()
                    .child({
                        let anchors = self.tip_anchors.clone();
                        let key = gpui::SharedString::from(format!("{prefix}-{member}"));
                        gpui::canvas(
                            move |bounds, _, _| {
                                anchors.borrow_mut().insert(key.clone(), bounds);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                    })
                    .flex_none()
                    .h(px(VOICE_MEMBER_ROW_H))
                    .pl(px(if popout { 0. } else { space_xs }))
                    .pr(px(if popout { 0. } else { space_xs }))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .size(px(24.))
                            .rounded_full()
                            .when(avatar.is_none(), |d| d.bg(color("--background-mod-subtle")))
                            .relative()
                            .children(
                                avatar.map(|picture| img(picture).size(px(24.)).rounded_full()),
                            )
                            // The ring is drawn over the avatar: a 3px `--background-base-lower` inset shadow
                            // under a 2px `--status-speaking` one (module 556525), both under a 50ms transition.
                            .child({
                                let (inner, backing) =
                                    super::motion::messages::speaking_rings(member, speaking);
                                div()
                                    .absolute()
                                    .inset_0()
                                    .child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .rounded_full()
                                            .border(px(backing))
                                            .border_color(color("--background-base-lower")),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .rounded_full()
                                            .border(px(inner))
                                            .border_color(color("--status-speaking")),
                                    )
                            }),
                    )
                    // `username_YUoOxm`: `flex: 1 1 auto`, one line cut with an ellipsis, optional `(Guest)` suffix,
                    // followed by the user's non-interactive primary-guild clan tag chiplet (`clanTag_YUoOxm`).
                    .child({
                        let tag_chip = (!super::plugin_hooks::declutter::hides_clan_tag())
                            .then_some(user.tag.as_ref())
                            .flatten()
                            .map(|tag| {
                                let badge = tag.badge_url().and_then(|url| {
                                    let found = self.images.get(&url).cloned();
                                    if found.is_none() {
                                        self.want_image(url.clone(), url, cx);
                                    }
                                    found
                                });
                                div()
                                    .id(gpui::SharedString::from(format!(
                                        "{prefix}-tag-{channel}-{member}"
                                    )))
                                    .flex_none()
                                    .parity("voice-member-tag")
                                    .ml(px(4.))
                                    .h(px(18.))
                                    .px(px(4.))
                                    .gap(px(3.))
                                    .rounded(px(4.))
                                    .bg(color("--background-mod-subtle"))
                                    .group_hover(row_group.clone(), |style| {
                                        style.bg(color("--background-mod-normal"))
                                    })
                                    .flex()
                                    .items_center()
                                    .children(badge.map(|image| {
                                        img(image)
                                            .flex_none()
                                            .size(px(16.))
                                            .object_fit(gpui::ObjectFit::Contain)
                                    }))
                                    .child(
                                        div()
                                            .max_w(px(56.))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(11.))
                                            .line_height(px(14.))
                                            .font_weight(FontWeight(600.))
                                            .text_color(color("--text-default"))
                                            .child(gpui::SharedString::from(tag.tag.clone())),
                                    )
                            });
                        let name_el = match role_look.and_then(|look| look.gradient) {
                            Some(colors) => {
                                super::role_gradient::name(voice_name, colors).into_any_element()
                            }
                            None => super::name_styles::name(
                                format!("voice-member-name-{}", user.id),
                                voice_name,
                                self.name_styles(&user, scope).as_ref(),
                                super::name_styles::Display::Font,
                            )
                            .into_any_element(),
                        };
                        // `.container_kQORUk` (10e6ac2b444f0ee4): one clipped line in which the username
                        // (`usernameContainer`, `max-width: 100%`) never gives up width to the chiplet after it, so
                        // a narrow row cuts the name only once the chiplet is already out of view.
                        // Stateful `.id(...)` keeps GPUI's `hover_state.group` cached during `request_layout` so
                        // `text_color` actually transitions to `--interactive-text-hover` when hovered.
                        let name_line = div()
                            .min_w(px(0.))
                            .overflow_hidden()
                            .parity("voice-member-name-line")
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .id(gpui::SharedString::from(format!(
                                        "{prefix}-name-{channel}-{member}"
                                    )))
                                    .flex_shrink_0()
                                    .parity("voice-member-name")
                                    .max_w_full()
                                    .truncate()
                                    .text_size(px(14.))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight(500.))
                                    .text_color(match role_look {
                                        Some(look) => gpui::rgb(look.color),
                                        None => color(if speaking || row_selected {
                                            "--interactive-text-active"
                                        } else {
                                            "--channels-default"
                                        }),
                                    })
                                    .when(brightens_on_hover, |this| {
                                        this.group_hover(row_group, |style| {
                                            style.text_color(color("--interactive-text-hover"))
                                        })
                                    })
                                    .child(name_el),
                            )
                            .when(is_guest, |line| {
                                line.child(
                                    div()
                                        .flex_none()
                                        .ml(px(4.))
                                        .text_size(px(14.))
                                        .line_height(px(18.))
                                        .font_weight(FontWeight(500.))
                                        .text_color(color("--text-feedback-positive"))
                                        .child(dc_intl::t("pFO/Ph")),
                                )
                            })
                            .children(tag_chip);
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .justify_center()
                            .child(name_line)
                            .children(timer_under)
                    })
                    .children(buttons_left)
                    // `.icons_YUoOxm`: grouped right-side indicators with tight 4px gap.
                    .when(!right_icons.is_empty(), |row| {
                        row.child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .children(right_icons),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }
}

/// The height of a voice user row (`.content_YUoOxm`).
pub(super) const VOICE_MEMBER_ROW_H: f32 = 32.;

/// The height of the avatar strip of a collapsed voice channel (`vu-collapsed`).
const COLLAPSED_ROW_H: f32 = 28.;

/// The rows of a list of `total` rows `VOICE_MEMBER_ROW_H` high that meet the span `from..to` (measured from the first
/// row's top): the first of them and the one after the last.
pub(super) fn voice_member_rows_in(from: f32, to: f32, total: usize) -> (usize, usize) {
    let first = (from / VOICE_MEMBER_ROW_H).floor().clamp(0., total as f32) as usize;
    let last = (to / VOICE_MEMBER_ROW_H).floor() + 1.;
    (first, last.clamp(first as f32, total as f32) as usize)
}

fn stage_listening_label(audience: usize) -> String {
    let raw = dc_intl::format("+v2pN2", &[("count", dc_intl::Arg::Num(audience as f64))]);
    if raw == "+v2pN2" {
        dc_intl::msg!("L9FN16", userCount = audience)
    } else {
        raw
    }
}

/// The colour of a stream source without an icon (module 118277): one of six, chosen by the name's hash.
fn source_color(name: &str) -> u32 {
    const COLORS: [u32; 6] = [1752220, 3066993, 3447003, 0x9b59b6, 0xe91e63, 0xf1c40f];
    let mut hash: i32 = 5381;
    for unit in name.encode_utf16() {
        hash = hash.wrapping_mul(33) ^ i32::from(unit);
    }
    COLORS[(hash as u32 % 6) as usize]
}

#[cfg(test)]
mod session_tests {
    use super::{
        AfterFailedWait, AfterMoveWait, REJOIN_CUTOFF, after_failed_wait, after_move_wait,
        rejoin_timed_out, taken_elsewhere,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn unexpected_failed_disconnect_keeps_retrying_on_the_stored_server() {
        assert_eq!(
            after_failed_wait(Some((true, false, 7)), 7),
            AfterFailedWait::Restart
        );
        // Reconnected, replaced, or already ended: do nothing.
        assert_eq!(
            after_failed_wait(Some((true, true, 7)), 7),
            AfterFailedWait::Nothing
        );
        assert_eq!(
            after_failed_wait(Some((true, false, 8)), 7),
            AfterFailedWait::Nothing
        );
        assert_eq!(after_failed_wait(None, 7), AfterFailedWait::Nothing);
    }

    #[test]
    fn a_new_gateway_session_leaves_a_call_idle_for_five_minutes() {
        let now = Instant::now() + Duration::from_secs(600);
        assert_eq!(REJOIN_CUTOFF, Duration::from_millis(300_000));
        assert!(!rejoin_timed_out(None, now), "never connected: rejoin");
        assert!(!rejoin_timed_out(Some(now - Duration::from_secs(299)), now));
        assert!(rejoin_timed_out(Some(now - Duration::from_secs(300)), now));
    }

    #[test]
    fn a_moved_call_without_a_new_server_restarts_or_ends_once_the_wait_ran_out() {
        // Still waiting on the connection the move closed: reuse the stored server, or end without one.
        assert_eq!(
            after_move_wait(Some((true, false, 4)), 4, true),
            AfterMoveWait::Restart
        );
        assert_eq!(
            after_move_wait(Some((true, false, 4)), 4, false),
            AfterMoveWait::End
        );
        // Reconnected, already restarted (a new generation or not started), or no call any more: nothing.
        assert_eq!(
            after_move_wait(Some((true, true, 4)), 4, true),
            AfterMoveWait::Nothing
        );
        assert_eq!(
            after_move_wait(Some((true, false, 5)), 4, true),
            AfterMoveWait::Nothing
        );
        assert_eq!(
            after_move_wait(Some((false, false, 4)), 4, false),
            AfterMoveWait::Nothing
        );
        assert_eq!(after_move_wait(None, 4, true), AfterMoveWait::Nothing);
    }

    #[test]
    fn another_session_in_the_same_call_takes_it() {
        assert!(taken_elsewhere("a", "b", (0, 500), (0, Some(500))));
        assert!(taken_elsewhere("a", "b", (7, 70), (7, Some(71))));
    }

    #[test]
    fn our_own_state_and_other_places_do_not() {
        assert!(!taken_elsewhere("a", "a", (0, 500), (0, Some(500))));
        assert!(!taken_elsewhere("a", "b", (0, 500), (0, Some(600))));
        assert!(!taken_elsewhere("a", "b", (7, 70), (8, Some(80))));
        // The other device leaving voice is not a move into our call.
        assert!(!taken_elsewhere("a", "b", (7, 70), (7, None)));
    }
}

#[cfg(test)]
mod stream_row_tests {
    use super::{source_color, source_letter, stream_quality_line, stream_titles};
    use dc_media::screen::Resolution;

    #[test]
    fn the_icon_colour_hashes_the_title_into_the_six_colours_of_module_118277() {
        // "Tüm Ekran" is the yellow one; the official client names a lone monitor "Ekran 1", which is purple.
        assert_eq!(source_color("Tüm Ekran"), 0xf1c40f);
        assert_eq!(source_color("Ekran 1"), 0x9b59b6);
        assert_eq!(source_color("Screen 1"), 1752220);
        // The hash runs over the title without punctuation.
        let (title, sanitized) = stream_titles(Some("General | gravecord fixture - Discord"));
        assert_eq!(title, "General | gravecord fixture - Discord");
        assert_eq!(sanitized, "General  gravecord fixture  Discord");
        assert_eq!(source_color(&sanitized), 0xf1c40f);
    }

    #[test]
    fn the_title_falls_back_to_go_live_and_the_letter_keeps_its_case() {
        assert_eq!(stream_titles(None).0, dc_intl::t("FeUKeA"));
        assert_eq!(stream_titles(Some("")).0, dc_intl::t("FeUKeA"));
        assert_eq!(source_letter("ekran 1"), "e");
        assert_eq!(source_letter(""), "?");
        let (_, sanitized) = stream_titles(Some("(1) YouTube"));
        assert_eq!(source_letter(&sanitized), "1");
    }

    #[test]
    fn the_quality_line_is_left_out_for_720p_below_60_fps() {
        assert_eq!(stream_quality_line(Resolution::P720, 30), None);
        assert_eq!(stream_quality_line(Resolution::P720, 15), None);
        let line = stream_quality_line(Resolution::P1440, 60).expect("1440p 60");
        assert!(line.contains("1440") && line.contains("60"), "{line}");
        assert!(stream_quality_line(Resolution::P720, 60).is_some());
        let source = stream_quality_line(Resolution::Source, 30).expect("source 30");
        assert!(source.starts_with(dc_intl::t("XjXqzh")), "{source}");
    }

    #[test]
    fn voice_list_orders_live_streamers_before_alphabetical_members() {
        let mut rows = [
            (false, "Merlin", 1u64),
            (true, "YourBFF", 2u64),
            (true, "urdead", 3u64),
            (false, "ajar632", 4u64),
        ];
        rows.sort_by_key(|&(live, name, id)| crate::ui::voice_invite::order_key(live, name, id));
        let names: Vec<&str> = rows.iter().map(|r| r.1).collect();
        assert_eq!(names, ["urdead", "YourBFF", "ajar632", "Merlin"]);
    }

    #[test]
    fn stage_listening_label_formats_count() {
        let label = super::stage_listening_label(12);
        assert!(label.contains("12") && label != "+v2pN2", "{label}");
    }

    #[test]
    fn speaking_ring_is_suppressed_when_muted_or_zero_volume() {
        use dc_state::VoiceState;
        let base = VoiceState::default();
        // Normal unmuted remote speaker lights the ring.
        assert!(super::should_show_speaking_ring(true, &base, false, false, None));
        assert!(super::should_show_speaking_ring(true, &base, false, false, Some((0.5, false))));
        // Not speaking -> off.
        assert!(!super::should_show_speaking_ring(false, &base, false, false, None));
        // Self-muted, server-muted, or stage-suppressed -> off.
        assert!(!super::should_show_speaking_ring(
            true,
            &VoiceState { self_mute: true, ..base.clone() },
            false,
            false,
            None,
        ));
        assert!(!super::should_show_speaking_ring(
            true,
            &VoiceState { mute: true, ..base.clone() },
            false,
            false,
            None,
        ));
        assert!(!super::should_show_speaking_ring(
            true,
            &VoiceState { suppress: true, ..base.clone() },
            false,
            false,
            None,
        ));
        // Locally muted or 0% local volume -> off.
        assert!(!super::should_show_speaking_ring(true, &base, false, false, Some((1.0, true))));
        assert!(!super::should_show_speaking_ring(true, &base, false, false, Some((0.0, false))));
        // Music bot that is only self_deaf (not muted) with non-zero volume still lights ring,
        // but goes dark when lowered to 0%.
        let bot = VoiceState { self_deaf: true, ..base.clone() };
        assert!(super::should_show_speaking_ring(true, &bot, false, false, Some((0.5, false))));
        assert!(!super::should_show_speaking_ring(true, &bot, false, false, Some((0.0, false))));
        // Self muted via engine -> off.
        assert!(!super::should_show_speaking_ring(true, &base, true, true, None));
    }
}

fn should_show_speaking_ring(
    speaking: bool,
    state: &dc_state::VoiceState,
    is_me: bool,
    self_engine_mute: bool,
    local_mix: Option<(f32, bool)>,
) -> bool {
    if !speaking || state.mute || state.self_mute || state.suppress {
        return false;
    }
    if is_me {
        return !self_engine_mute;
    }
    if let Some((volume, local_mute)) = local_mix
        && (local_mute || volume <= 0.0)
    {
        return false;
    }
    true
}

#[cfg(test)]
mod member_rows_tests {
    use super::voice_member_rows_in;

    #[test]
    fn the_rows_built_are_those_that_meet_the_span() {
        // Rows 0 to 3 meet the first 100px (row 3 covers 96 to 128).
        assert_eq!(voice_member_rows_in(-100., 100., 300), (0, 4));
        assert_eq!(voice_member_rows_in(320., 640., 300), (10, 21));
        // A span past the last row or before the first builds none of them.
        assert_eq!(voice_member_rows_in(10_000., 20_000., 300), (300, 300));
        assert_eq!(voice_member_rows_in(-5_000., -4_000., 300), (0, 0));
        assert_eq!(voice_member_rows_in(0., 50_000., 300), (0, 300));
        assert_eq!(voice_member_rows_in(0., 100., 0), (0, 0));
    }
}

/// A server with a crowded voice channel: its channel list and its call.
#[cfg(all(test, feature = "capture"))]
mod crowded_voice_tests {
    use crate::net::{Request, RequestQueue, request_channel};
    use crate::ui::Root;
    use dc_state::{Id, permissions};
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    const ME: Id = 1;
    const GUILD: Id = 100;
    const TEXT: Id = 10;
    const VOICE: Id = 20;
    const PEOPLE: u64 = 300;
    const FIRST: Id = 1000;

    fn window_test(test: fn(&mut TestAppContext)) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(move || {
                let mut app = TestAppContext::single();
                test(&mut app);
                app.run_until_parked();
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn crowded(cx: &mut TestAppContext) -> (Entity<Root>, &mut VisualTestContext) {
        let (root, _, cx) = crowded_with_requests(cx);
        (root, cx)
    }

    fn crowded_with_requests(
        cx: &mut TestAppContext,
    ) -> (Entity<Root>, RequestQueue, &mut VisualTestContext) {
        let (requests, queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        let everyone = (permissions::VIEW_CHANNEL | permissions::CONNECT).to_string();
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": ME.to_string(), "username": "me"},
                    "guilds": [{
                        "id": GUILD.to_string(),
                        "properties": {"name": "crowd", "owner_id": "2"},
                        "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": everyone}],
                        "channels": [
                            {"id": TEXT.to_string(), "type": 0, "name": "general", "position": 0},
                            {"id": VOICE.to_string(), "type": 2, "name": "General", "position": 1},
                        ],
                    }],
                    "private_channels": [],
                }),
            );
            for person in 0..PEOPLE {
                let id = (FIRST + person).to_string();
                root.stores.dispatch(
                    "VOICE_STATE_UPDATE",
                    &json!({
                        "guild_id": GUILD.to_string(), "channel_id": VOICE.to_string(), "user_id": id,
                        "session_id": format!("s{person}"), "self_mute": person.is_multiple_of(3),
                        "member": {"user": {"id": id, "username": format!("p{person:03}")}, "roles": []},
                    }),
                );
            }
            root.guild = Some(GUILD);
            root.channel = Some(TEXT);
            cx.notify();
        });
        cx.run_until_parked();
        (root, queue, cx)
    }

    /// In the call with the camera on.
    fn on_camera(root: &Entity<Root>, cx: &mut VisualTestContext) {
        root.update(cx, |root, _| {
            root.open_call(GUILD, VOICE);
            if let Some(call) = root.call.as_mut() {
                call.controls.set_camera(Some("camera".to_owned()));
                call.camera = true;
            }
        });
    }

    /// Channel and `self_video` of every voice state sent since the last look.
    fn voice_states(queue: &mut RequestQueue) -> Vec<(Option<Id>, bool)> {
        std::iter::from_fn(|| queue.try_recv())
            .filter_map(|request| match request {
                Request::VoiceState {
                    channel,
                    self_video,
                    ..
                } => Some((channel, self_video)),
                _ => None,
            })
            .collect()
    }

    /// (shown on, wanted from the connection)
    fn camera(root: &Entity<Root>, cx: &mut VisualTestContext) -> (bool, bool) {
        root.read_with(cx, |root, _| {
            let call = root.call.as_ref().unwrap();
            (call.camera, call.controls.camera_wanted())
        })
    }

    /// A lost voice connection, another voice server and a new gateway session leave the camera on.
    #[test]
    fn the_camera_stays_on_when_the_voice_connection_starts_over() {
        window_test(|cx| {
            let (root, mut queue, cx) = crowded_with_requests(cx);
            on_camera(&root, cx);
            voice_states(&mut queue);
            root.update(cx, |root, cx| root.restart_call(false, cx));
            assert_eq!(camera(&root, cx), (true, true));
            assert_eq!(voice_states(&mut queue), []);
            root.update(cx, |root, cx| root.restart_call(true, cx));
            assert_eq!(camera(&root, cx), (true, true));
            assert_eq!(voice_states(&mut queue), [(Some(VOICE), true)]);
        });
    }

    /// Moved to another channel by the server, the camera goes off.
    #[test]
    fn being_moved_turns_the_camera_off() {
        window_test(|cx| {
            let (root, mut queue, cx) = crowded_with_requests(cx);
            on_camera(&root, cx);
            voice_states(&mut queue);
            root.update(cx, |root, _| {
                root.after_voice_state(
                    None,
                    None,
                    &json!({
                        "guild_id": GUILD.to_string(), "channel_id": "21", "user_id": ME.to_string(),
                    }),
                );
            });
            assert_eq!(camera(&root, cx), (false, false));
            assert_eq!(voice_states(&mut queue), [(Some(21), false)]);
        });
    }

    /// The camera button works while the voice connection is away: no connection answers it then.
    #[test]
    fn the_camera_turns_off_between_connections() {
        window_test(|cx| {
            let (root, mut queue, cx) = crowded_with_requests(cx);
            on_camera(&root, cx);
            root.update(cx, |root, cx| root.restart_call(false, cx));
            voice_states(&mut queue);
            root.update(cx, |root, cx| root.voice_camera_toggle(cx));
            assert_eq!(camera(&root, cx), (false, false));
            assert_eq!(voice_states(&mut queue), [(Some(VOICE), false)]);
        });
    }

    /// The voice user rows the last frame built.
    fn built(root: &Entity<Root>, cx: &mut VisualTestContext) -> Vec<Id> {
        root.update(cx, |root, cx| {
            root.tip_anchors.borrow_mut().clear();
            cx.notify();
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            let mut ids: Vec<Id> = root
                .tip_anchors
                .borrow()
                .keys()
                .filter_map(|key| key.strip_prefix("voice-member-")?.parse().ok())
                .collect();
            ids.sort_unstable();
            ids
        })
    }

    /// A 300-person channel builds the rows near the view, not all of them, and the boxes standing for the rest keep
    /// the list as high as its bookkeeping says.
    #[test]
    fn only_the_voice_users_near_the_view_are_built() {
        window_test(|cx| {
            let (root, cx) = crowded(cx);
            let rows = built(&root, cx);
            assert!(rows.contains(&FIRST), "the first person is in view: {rows:?}");
            assert!(
                !rows.contains(&(FIRST + PEOPLE - 1)),
                "the last of {PEOPLE} people is far below the view"
            );
            assert!(
                !rows.is_empty() && rows.len() < 150,
                "{} of {PEOPLE} rows built",
                rows.len()
            );
            assert!(
                root.read_with(cx, |root, _| root.sidebar_window.borrow().is_exact()),
                "the list's height follows its bookkeeping"
            );
        });
    }

    /// The person whose hover card is open after the pointer came to the row of `FIRST` and the card's delay ended,
    /// with `between` run before the delay ended and `after` once it had.
    fn card_after(
        between: fn(&mut Root, &mut gpui::Context<Root>),
        after: fn(&mut Root, &mut gpui::Context<Root>),
        cx: &mut TestAppContext,
    ) -> Option<Id> {
        let (root, cx) = crowded(cx);
        for _ in 0..3 {
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        let target = crate::ui::voice_user_popout::VoiceUserTarget {
            guild: GUILD,
            channel: VOICE,
            user: FIRST,
        };
        root.update(cx, |root, cx| root.voice_row_hover(target, true, cx));
        let step = |change: fn(&mut Root, &mut gpui::Context<Root>), cx: &mut VisualTestContext| {
            for _ in 0..2 {
                root.update(cx, |root, cx| {
                    change(root, cx);
                    cx.notify();
                });
                cx.run_until_parked();
            }
        };
        step(between, cx);
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(1000));
        cx.run_until_parked();
        step(after, cx);
        root.read_with(cx, |root, _| root.voice_popout_user())
    }

    fn scroll_far(root: &mut Root, _: &mut gpui::Context<Root>) {
        root.sidebar_scroll
            .handle
            .set_offset(gpui::point(gpui::px(0.), gpui::px(-7000.)));
    }

    /// The hover card of a voice user goes with their row: scrolled far away, the person gone to another channel,
    /// another server opened. A row that is still there keeps it.
    #[test]
    fn a_voice_users_hover_card_closes_with_their_row() {
        window_test(|cx| assert_eq!(card_after(|_, _| {}, |_, _| {}, cx), Some(FIRST)));
        window_test(|cx| assert_eq!(card_after(|_, _| {}, scroll_far, cx), None));
        window_test(|cx| {
            let leave = |root: &mut Root, _: &mut gpui::Context<Root>| {
                root.stores.dispatch(
                    "VOICE_STATE_UPDATE",
                    &json!({
                        "guild_id": GUILD.to_string(), "channel_id": null, "user_id": FIRST.to_string(),
                        "session_id": "s0",
                    }),
                );
            };
            assert_eq!(card_after(|_, _| {}, leave, cx), None);
        });
        window_test(|cx| {
            let home = |root: &mut Root, _: &mut gpui::Context<Root>| {
                root.guild = None;
                root.channel = None;
            };
            assert_eq!(card_after(|_, _| {}, home, cx), None);
        });
    }

    /// A row that goes before its card opened never opens it.
    #[test]
    fn a_voice_user_row_that_is_gone_opens_no_hover_card() {
        window_test(|cx| assert_eq!(card_after(scroll_far, |_, _| {}, cx), None));
    }

    /// Leaving voice puts out the speaking rings of the people left in the channel: nothing tells us who speaks
    /// there once our connection is gone.
    #[test]
    fn leaving_voice_puts_out_the_speaking_rings_of_the_channel() {
        window_test(|cx| {
            let (root, cx) = crowded(cx);
            root.update(cx, |root, cx| {
                root.speaking.insert(FIRST);
                root.end_voice(true, cx);
            });
            assert!(root.read_with(cx, |root, _| root.speaking.is_empty()));
        });
    }

    /// So does a call that takes the place of another one, as a click on another voice channel does.
    #[test]
    fn a_call_in_another_channel_puts_out_the_speaking_rings_of_the_last() {
        window_test(|cx| {
            let (root, cx) = crowded(cx);
            root.update(cx, |root, _| {
                root.open_call(GUILD, VOICE);
                root.speaking.insert(FIRST);
                root.open_call(GUILD, VOICE + 1);
            });
            assert!(root.read_with(cx, |root, _| root.speaking.is_empty()));
        });
    }

    /// In a call of 300 people the grid builds the tiles of the rows that reach into the view, not all 300.
    #[test]
    fn only_the_call_tiles_in_view_are_built() {
        window_test(|cx| {
            let (root, cx) = crowded(cx);
            root.update(cx, |root, cx| {
                root.open_call(GUILD, VOICE);
                root.channel = Some(VOICE);
                cx.notify();
            });
            cx.run_until_parked();
            let tiles = (FIRST..FIRST + PEOPLE)
                .filter(|id| {
                    let selector = Box::leak(format!("vtile-{id}").into_boxed_str());
                    cx.debug_bounds(selector).is_some()
                })
                .count();
            assert!(tiles > 0 && tiles < 60, "{tiles} of {PEOPLE} tiles built");
        });
    }

    /// The people whose tile is in the grid now.
    fn call_tiles(cx: &mut VisualTestContext) -> Vec<Id> {
        (FIRST..FIRST + PEOPLE)
            .filter(|id| {
                let selector = Box::leak(format!("vtile-{id}").into_boxed_str());
                cx.debug_bounds(selector).is_some()
            })
            .collect()
    }

    /// The grid of a call of 300 people scrolls to the last of them. Only the tiles in view are built and keep their
    /// camera; another channel takes the grid away, and it comes back at its top.
    #[test]
    fn the_grid_of_a_big_call_scrolls_to_everyone() {
        window_test(|cx| {
            let (root, cx) = crowded(cx);
            root.update(cx, |root, cx| {
                for person in 0..PEOPLE {
                    root.stores.dispatch(
                        "VOICE_STATE_UPDATE",
                        &json!({
                            "guild_id": GUILD.to_string(), "channel_id": VOICE.to_string(),
                            "user_id": (FIRST + person).to_string(), "session_id": format!("s{person}"),
                            "self_video": true,
                        }),
                    );
                }
                root.open_call(GUILD, VOICE);
                root.channel = Some(VOICE);
                cx.notify();
            });
            cx.run_until_parked();
            let offscreen = |cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| root.vv.offscreen_cameras.clone())
            };
            let show = |channel: Id, cx: &mut VisualTestContext| {
                root.update(cx, |root, cx| {
                    root.channel = Some(channel);
                    cx.notify();
                });
                cx.run_until_parked();
            };
            let mut seen = std::collections::HashSet::new();
            let mut last = f32::MAX;
            loop {
                let tiles = call_tiles(cx);
                assert!(
                    !tiles.is_empty() && tiles.len() < 60,
                    "{} tiles",
                    tiles.len()
                );
                let hidden = offscreen(cx);
                assert!(tiles.iter().all(|id| !hidden.contains(id)));
                assert_eq!(tiles.len() + hidden.len(), PEOPLE as usize);
                seen.extend(tiles);
                let at =
                    root.read_with(cx, |root, _| f32::from(root.vv.grids[0].scroll.offset().y));
                if at == last {
                    break;
                }
                last = at;
                root.update(cx, |root, cx| {
                    let next = gpui::point(gpui::px(0.), gpui::px(at - 200.));
                    root.vv.grids[0].scroll.set_offset(next);
                    cx.notify();
                });
                cx.run_until_parked();
            }
            assert!(last < -1000., "scrolled to {last}");
            assert_eq!(seen.len(), PEOPLE as usize, "everyone was in view once");
            assert!(offscreen(cx).contains(&FIRST));
            show(TEXT, cx);
            assert!(offscreen(cx).is_empty());
            show(VOICE, cx);
            assert_eq!(
                root.read_with(cx, |root, _| f32::from(root.vv.grids[0].scroll.offset().y)),
                0.
            );
            assert!(call_tiles(cx).contains(&FIRST));
        });
    }

    /// A camera tile below the view is not drawn, and the wait for its first picture ends with it.
    #[test]
    fn the_tiles_out_of_view_stop_waiting_for_a_picture() {
        window_test(|cx| {
            let (root, cx) = crowded(cx);
            let now = std::time::Instant::now();
            root.update(cx, |root, cx| {
                for id in FIRST..FIRST + PEOPLE {
                    root.video_ready.borrow_mut().observe(id, true, now);
                }
                root.open_call(GUILD, VOICE);
                root.channel = Some(VOICE);
                cx.notify();
            });
            cx.run_until_parked();
            let waiting = root.update(cx, |root, _| {
                let mut ready = root.video_ready.borrow_mut();
                (FIRST..FIRST + PEOPLE)
                    .filter(|id| !ready.observe(*id, true, now).1)
                    .count()
            });
            assert_eq!(waiting, 0, "{waiting} of {PEOPLE} still wait");
        });
    }

    /// A camera that reached its error and went off loses the error, whether its tile is drawn or not, so turning
    /// it on again starts a fresh wait.
    #[test]
    fn a_camera_turned_off_below_the_view_drops_its_error() {
        window_test(|cx| {
            let (root, cx) = crowded(cx);
            let start = std::time::Instant::now();
            let late = start + std::time::Duration::from_secs(25);
            root.update(cx, |root, cx| {
                let mut ready = root.video_ready.borrow_mut();
                for id in FIRST..FIRST + PEOPLE {
                    ready.observe(id, true, start);
                    assert!(ready.observe(id, true, late).0);
                }
                drop(ready);
                root.open_call(GUILD, VOICE);
                root.channel = Some(VOICE);
                cx.notify();
            });
            cx.run_until_parked();
            let failed = root.update(cx, |root, _| {
                let mut ready = root.video_ready.borrow_mut();
                (FIRST..FIRST + PEOPLE)
                    .filter(|id| ready.observe(*id, true, late).0)
                    .count()
            });
            assert_eq!(failed, 0, "{failed} of {PEOPLE} cameras that are off still show the error");
        });
    }
}
