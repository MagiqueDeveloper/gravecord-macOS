//! The commands and events of companion programs connected to the local RPC server (`dc_rpc`): a Stream Deck, a desk
//! panel, an overlay. The server checks the scopes and the arguments; here its questions are answered from the stores
//! and carried out with the functions the buttons use, and the states somebody follows are given to it (modules 596339,
//! 90924 and 546983).
//!
//! Nothing here runs until a program connects: [`Rpc::hub`] is empty until then, and after that an event is only
//! built when [`Hub::wants`] says that somebody listens.

use super::{Root, oauth, soundboard};
use crate::plugins::passcode_lock::locked;
use dc_rpc::payload::{self, Target};
use dc_rpc::{Answer, Ask, Event, Hub, RpcError, Topic, codes};
use dc_state::{Id, permissions};
use gpui::Context;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Changes this close together are told as one.
const SETTLE: Duration = Duration::from_millis(30);
/// How long a request for the soundboard waits for sounds that were not loaded yet.
const SOUNDS_WAIT: Duration = Duration::from_secs(4);
/// `GUILD_STAGE_VOICE`.
const STAGE: u64 = 13;

#[derive(Default)]
pub(super) struct Rpc {
    /// The server's side of the questions and subscriptions, from the first program that connects on.
    hub: Option<Arc<Hub>>,
    /// The changes of this view are watched.
    watching: bool,
    /// A sync is on its way.
    syncing: bool,
    /// The voice channel `VOICE_CHANNEL_SELECT` was last told about, while somebody listens.
    voice: Option<Option<Id>>,
    /// `AUTHORIZE` requests whose window has not opened yet, oldest first.
    waiting: VecDeque<(u64, Value)>,
    /// The `AUTHORIZE` request whose window is open.
    authorizing: Option<u64>,
    /// Soundboard requests that wait for the sounds, and until when.
    sounds: Vec<(u64, Ask, Instant)>,
    /// Such a wait ran out once: a server that never sends its sounds holds up no later request.
    sounds_waited: bool,
    /// The audio devices were listed, which the first time takes too long for the view's thread.
    devices: bool,
    /// Voice settings requests that wait for that list.
    early: Vec<(u64, Ask)>,
}

fn invalid(code: i64, message: &str) -> Answer {
    Err(RpcError::new(code, message))
}

fn volume(factor: f32) -> f64 {
    (f64::from(factor) * 10_000.).round() / 100.
}

/// What a program may still ask while the app is locked: as with the keybinds, a call goes on with mute and deafen, and
/// nothing of the account is told, opened or changed. `AUTHORIZE` waits for the unlock by itself.
fn allowed_while_locked(ask: &Ask) -> bool {
    match ask {
        Ask::Authorize { .. } | Ask::VoiceSettings => true,
        // A subscription may start; its events wait.
        Ask::KnowsChannel(_) | Ask::KnowsGuild(_) => true,
        Ask::SetVoiceSettings { args } => args
            .as_object()
            .is_some_and(|args| args.keys().all(|key| key == "mute" || key == "deaf")),
        _ => false,
    }
}

/// Whether a `SET_VOICE_SETTINGS` presses deafen, and then mute. A deafened account counts as muted (`isSelfMute()`).
fn voice_toggles(args: &Value, deaf: bool, mute: bool) -> (bool, bool) {
    let deaf_now = args["deaf"].as_bool().unwrap_or(deaf);
    let muted = mute || deaf_now;
    (
        deaf_now != deaf,
        args["mute"].as_bool().is_some_and(|mute| mute != muted),
    )
}

impl Root {
    /// An event of the RPC server that is a question or concerns one.
    pub(super) fn rpc_client_event(&mut self, event: Event, cx: &mut Context<Self>) {
        if self.rpc.hub.is_none() {
            self.rpc.hub = crate::rpc::hub();
        }
        if !std::mem::replace(&mut self.rpc.watching, true) {
            cx.observe(&cx.entity(), |this, _, cx| this.rpc_touch(cx))
                .detach();
            self.rpc_list_devices(cx);
        }
        match event {
            Event::Ask { id, ask, .. } => self.rpc_asked(id, ask, cx),
            Event::Withdrawn { id } => self.rpc_withdrawn(id, cx),
            Event::Subscribed { topic } => {
                if topic == Topic::VoiceChannelSelect && self.rpc.voice.is_none() {
                    self.rpc.voice = Some(self.call.as_ref().map(|call| call.channel));
                }
                self.rpc_sync(cx);
            }
            _ => {}
        }
    }

    /// Starts the watcher of the audio devices away from this thread, then answers who waited for it.
    fn rpc_list_devices(&mut self, cx: &mut Context<Self>) {
        // A harness run lists no devices of the computer it runs on.
        if crate::storage::is_capture_run() {
            self.rpc.devices = true;
            return;
        }
        let listed = cx.background_executor().spawn(async {
            dc_voice::devices::watch();
        });
        cx.spawn(async move |this, cx| {
            listed.await;
            let _ = this.update(cx, |this, cx| {
                this.rpc.devices = true;
                for (id, ask) in std::mem::take(&mut this.rpc.early) {
                    this.rpc_asked(id, ask, cx);
                }
                this.rpc_touch(cx);
            });
        })
        .detach();
    }

    fn rpc_answer(&self, id: u64, answer: Answer) {
        if let Some(hub) = &self.rpc.hub {
            hub.answer(id, answer);
        }
    }

    fn rpc_asked(&mut self, id: u64, ask: Ask, cx: &mut Context<Self>) {
        if locked() && !allowed_while_locked(&ask) {
            self.rpc_answer(id, invalid(codes::UNKNOWN_ERROR, "The app is locked"));
            return;
        }
        match ask {
            Ask::Authorize { args } => {
                self.rpc.waiting.push_back((id, args));
                self.rpc_authorize_next(cx);
            }
            Ask::SoundboardSounds | Ask::PlaySoundboardSound { .. } => {
                self.soundboard_request();
                self.rpc
                    .sounds
                    .push((id, ask, Instant::now() + SOUNDS_WAIT));
                self.rpc_sounds(cx);
                self.rpc_touch(cx);
            }
            Ask::VoiceSettings | Ask::SetVoiceSettings { .. } if !self.rpc.devices => {
                self.rpc.early.push((id, ask));
            }
            ask => {
                let answer = self.rpc_run(ask, cx);
                self.rpc_answer(id, answer);
                self.rpc_touch(cx);
            }
        }
    }

    // ---- authorization ----

    /// Opens the window of the next `AUTHORIZE` request once no other consent is open and the app is not locked. The
    /// request of a window that was replaced is told that the person cancelled.
    fn rpc_authorize_next(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.rpc.authorizing {
            if self.oauth_is_rpc(id) {
                return;
            }
            self.rpc_authorized(id, oauth::cancel_reply());
        }
        while self.activities.oauth.is_none() && !locked() {
            let Some((id, args)) = self.rpc.waiting.pop_front() else {
                return;
            };
            self.rpc.authorizing = Some(id);
            if let Err(error) = self.oauth_begin_rpc(id, &args, cx) {
                self.rpc_authorized(id, Err(error));
            }
        }
    }

    /// The window of request `id` is done: its code or its error goes back to the program. The code is not logged.
    pub(super) fn rpc_authorized(&mut self, id: u64, result: Result<Value, (u32, String)>) {
        if self.rpc.authorizing == Some(id) {
            self.rpc.authorizing = None;
        }
        self.rpc_answer(
            id,
            result.map_err(|(code, message)| RpcError::new(code.into(), message)),
        );
    }

    /// The program left or gave up: its window goes too.
    fn rpc_withdrawn(&mut self, id: u64, cx: &mut Context<Self>) {
        self.rpc.waiting.retain(|(waiting, _)| *waiting != id);
        self.rpc.sounds.retain(|(waiting, ..)| *waiting != id);
        self.rpc.early.retain(|(waiting, _)| *waiting != id);
        if self.rpc.authorizing == Some(id) {
            self.rpc.authorizing = None;
            if self.oauth_is_rpc(id) {
                self.oauth_drop(cx);
            }
            self.rpc_authorize_next(cx);
        }
    }

    // ---- commands ----

    fn rpc_run(&mut self, ask: Ask, cx: &mut Context<Self>) -> Answer {
        match ask {
            Ask::KnowsChannel(id) => match self.rpc_channel(&id) {
                Some(_) => Ok(Value::Null),
                None => Err(payload::invalid_channel(&id)),
            },
            Ask::KnowsGuild(id) => match self.rpc_guild(&id) {
                Some(_) => Ok(Value::Null),
                None => Err(payload::invalid_guild(&id)),
            },
            Ask::Channel { id, private } => {
                let channel = self
                    .rpc_channel(&id)
                    .ok_or_else(|| payload::invalid_channel(&id))?;
                if channel.guild.is_none() && !private {
                    return invalid(codes::INVALID_PERMISSIONS, "Invalid scope");
                }
                Ok(channel.json())
            }
            Ask::Channels { guild } => self.rpc_channels(guild.as_deref()),
            Ask::Guild(id) => {
                let guild = self
                    .rpc_guild(&id)
                    .ok_or_else(|| payload::invalid_guild(&id))?;
                Ok(guild_payload(guild).detailed_json(guild.vanity_url_code.as_deref()))
            }
            Ask::Guilds => {
                let guilds: Vec<Value> = self
                    .stores
                    .guilds
                    .iter()
                    .map(|guild| guild_payload(guild).json())
                    .collect();
                Ok(json!({ "guilds": guilds }))
            }
            Ask::SelectedVoiceChannel => Ok(self
                .call
                .as_ref()
                .and_then(|call| self.rpc_channel(&call.channel.to_string()))
                .map_or(Value::Null, |channel| channel.json())),
            Ask::SelectVoiceChannel {
                channel,
                force,
                navigate,
            } => self.rpc_select_voice(channel, force, navigate, cx),
            Ask::SelectTextChannel { channel } => self.rpc_select_text(channel, cx),
            Ask::VoiceSettings => Ok(self.rpc_voice_settings().json()),
            Ask::SetVoiceSettings { args } => {
                self.rpc_set_voice_settings(&args, cx);
                let (deaf, mute) = voice_toggles(&args, self.self_deaf, self.self_mute);
                if deaf {
                    self.toggle_self_deaf(cx);
                }
                if mute {
                    self.toggle_self_mute(cx);
                }
                Ok(self.rpc_voice_settings().json())
            }
            Ask::SetUserVoiceSettings { args } => self.rpc_set_user_voice(&args, cx),
            Ask::ToggleVideo => {
                if let Some(call) = &self.call {
                    let asks = !call.controls.camera_wanted() && self.always_preview_video();
                    self.voice_camera_clicked(cx);
                    if asks {
                        self.rpc_show_window();
                    }
                }
                Ok(Value::Null)
            }
            Ask::ToggleScreenshare { pid } => {
                self.toggle_screen_share_of(pid, cx);
                Ok(Value::Null)
            }
            // Answered elsewhere (`rpc_asked`).
            Ask::Authorize { .. } | Ask::SoundboardSounds | Ask::PlaySoundboardSound { .. } => {
                invalid(codes::UNKNOWN_ERROR, "Unknown Error")
            }
        }
    }

    /// Brings the window up for something the person has to answer.
    pub(super) fn rpc_show_window(&self) {
        if !crate::storage::is_capture_run() {
            let _ = self
                .updates
                .send(crate::net::Update::Tray(crate::tray::Action::Show));
        }
    }

    fn rpc_guild(&self, id: &str) -> Option<&dc_state::Guild> {
        self.stores.guild(id.parse().ok()?)
    }

    /// A channel, thread or direct message the account knows (`SN` of module 90924).
    fn rpc_channel(&self, id: &str) -> Option<payload::Channel> {
        let id: Id = id.parse().ok()?;
        if let Some(known) = self.stores.private_channels.iter().find(|dm| dm.id == id) {
            return Some(payload::Channel {
                id: id.to_string(),
                name: known.name.clone().unwrap_or_default(),
                kind: known.kind,
                bitrate: 64_000,
                voice_states: self.rpc_voice_states(0, id),
                ..payload::Channel::default()
            });
        }
        let guild = self.stores.guild_of_channel(id)?;
        if let Some(known) = guild.channels.iter().find(|known| known.id == id) {
            return Some(payload::Channel {
                id: id.to_string(),
                name: known.name.clone(),
                kind: known.kind.as_u64(),
                topic: known.topic.clone().unwrap_or_default(),
                bitrate: if known.bitrate == 0 {
                    64_000
                } else {
                    known.bitrate
                },
                user_limit: known.user_limit,
                guild: Some(guild.id.to_string()),
                position: known.position,
                voice_states: self.rpc_voice_states(guild.id, id),
            });
        }
        let thread = guild.threads.iter().find(|known| known.id == id)?;
        Some(payload::Channel {
            id: id.to_string(),
            name: thread.name.clone(),
            kind: thread.kind,
            bitrate: 64_000,
            guild: Some(guild.id.to_string()),
            voice_states: self.rpc_voice_states(guild.id, id),
            ..payload::Channel::default()
        })
    }

    /// The people in a voice channel (`qG`); somebody whose account is not loaded yet is left out until it is.
    fn rpc_voice_states(&self, guild: Id, channel: Id) -> Vec<payload::VoiceState> {
        let me = self.stores.current_user.as_ref();
        self.stores
            .voice_members(guild, channel)
            .into_iter()
            .filter_map(|state| {
                let id = state.user_id;
                let mine = me.filter(|me| me.id == id);
                let user = mine.or_else(|| self.stores.users.get(&id))?;
                let nick = if guild == 0 {
                    self.stores.friend_nickname(id).map(str::to_owned)
                } else {
                    self.stores
                        .members
                        .get(guild, id)
                        .and_then(|member| member.nick.clone())
                };
                let (factor, muted) = self.rpc_user_mix(id);
                Some(payload::VoiceState {
                    nick: nick.unwrap_or_else(|| user.display_name().to_owned()),
                    local_mute: muted && mine.is_none(),
                    volume: volume(factor),
                    mute: state.mute,
                    deaf: state.deaf,
                    self_mute: state.self_mute,
                    self_deaf: state.self_deaf,
                    suppress: state.suppress,
                    user: crate::rpc::user_json(user),
                })
            })
            .collect()
    }

    fn rpc_user_mix(&self, user: Id) -> (f32, bool) {
        self.context.mix.get(&user).copied().unwrap_or((1., false))
    }

    fn rpc_channels(&self, guild: Option<&str>) -> Answer {
        let one = match guild {
            Some(id) => Some(
                self.rpc_guild(id)
                    .ok_or_else(|| payload::invalid_guild(id))?
                    .id,
            ),
            None => None,
        };
        let mut channels = Vec::new();
        let me = self.stores.me();
        for guild in &self.stores.guilds {
            if one.is_some_and(|one| one != guild.id) {
                continue;
            }
            for channel in &guild.channels {
                let seen = me.is_some_and(|me| {
                    permissions::can_in_channel(guild, channel, me, permissions::VIEW_CHANNEL)
                });
                if seen {
                    channels.push(json!({"id": channel.id.to_string(), "name": channel.name,
                        "type": channel.kind.as_u64()}));
                }
            }
        }
        if one.is_none() {
            channels.extend(self.stores.private_channels.iter().map(|dm| {
                json!({"id": dm.id.to_string(), "name": dm.name.as_deref().unwrap_or_default(),
                    "type": dm.kind})
            }));
        }
        Ok(json!({ "channels": channels }))
    }

    /// What the checks of the two select commands read of a channel.
    fn rpc_target(&self, channel: &payload::Channel) -> Target {
        let (Ok(id), guild) = (
            channel.id.parse::<Id>(),
            channel
                .guild
                .as_ref()
                .and_then(|guild| guild.parse::<Id>().ok()),
        ) else {
            return Target::default();
        };
        let Some(guild) = guild else {
            return Target {
                kind: channel.kind,
                ..Target::default()
            };
        };
        // A thread has the permissions of its channel.
        let known = self.stores.guild(guild);
        let place = known
            .and_then(|guild| guild.threads.iter().find(|thread| thread.id == id))
            .map_or(id, |thread| thread.parent_id);
        let can = |bit| {
            self.stores
                .guild_channel(place)
                .is_some_and(|(_, channel)| self.can_in_channel(channel, bit))
        };
        Target {
            kind: channel.kind,
            in_guild: true,
            full: if channel.kind == STAGE {
                self.stage_channel_is_full(guild, id)
            } else {
                self.voice_channel_is_full(guild, id)
            },
            can_connect: can(permissions::CONNECT),
            can_view: can(permissions::VIEW_CHANNEL),
        }
    }

    fn rpc_select_voice(
        &mut self,
        channel: Option<String>,
        force: bool,
        navigate: bool,
        cx: &mut Context<Self>,
    ) -> Answer {
        let Some(id) = channel else {
            if self.call.is_some() {
                self.leave_voice(cx);
            }
            return Ok(Value::Null);
        };
        let current = self.call.as_ref().map(|call| call.channel.to_string());
        let found = self.rpc_channel(&id);
        let target = found.as_ref().map(|channel| self.rpc_target(channel));
        payload::check_voice_target(&id, current.as_deref(), force, target)?;
        let found = found.ok_or_else(|| payload::invalid_channel(&id))?;
        let guild = found
            .guild
            .as_ref()
            .and_then(|guild| guild.parse().ok())
            .unwrap_or(0);
        if let Ok(channel) = id.parse::<Id>() {
            if navigate {
                self.join_voice_now(guild, channel, cx);
            } else {
                self.move_voice_quietly(guild, channel, cx);
            }
        }
        Ok(found.json())
    }

    fn rpc_select_text(&mut self, channel: Option<String>, cx: &mut Context<Self>) -> Answer {
        let Some(id) = channel else {
            self.select_home(None);
            cx.notify();
            return Ok(Value::Null);
        };
        let found = self.rpc_channel(&id);
        let target = found.as_ref().map(|channel| self.rpc_target(channel));
        payload::check_text_target(&id, target)?;
        let found = found.ok_or_else(|| payload::invalid_channel(&id))?;
        let guild: Option<Id> = found.guild.as_ref().and_then(|guild| guild.parse().ok());
        if let Ok(channel) = id.parse::<Id>() {
            match guild {
                Some(guild) => self.select(guild, Some(channel)),
                None => self.select_home(Some(channel)),
            }
            self.request_images();
            cx.notify();
        }
        Ok(found.json())
    }

    fn rpc_set_user_voice(&mut self, args: &Value, cx: &mut Context<Self>) -> Answer {
        let id = args["user_id"].as_str().unwrap_or_default();
        let me = self.stores.current_user.as_ref().map(|me| me.id);
        let user = id
            .parse::<Id>()
            .ok()
            .filter(|user| Some(*user) != me && self.stores.users.get(user).is_some());
        let Some(user) = user else {
            return invalid(codes::INVALID_USER, &format!("Invalid user id: {id}"));
        };
        let before = self.rpc_user_mix(user);
        let factor = args["volume"]
            .as_f64()
            .map_or(before.0, |volume| (volume / 100.) as f32);
        let muted = args["mute"].as_bool().unwrap_or(before.1);
        if (factor, muted) != before {
            self.set_user_mix(user, factor, muted);
            cx.notify();
        }
        let (factor, muted) = self.rpc_user_mix(user);
        Ok(payload::user_voice_settings(id, volume(factor), muted))
    }

    // ---- soundboard ----

    /// Answers the soundboard requests whose sounds are there, or that waited long enough.
    fn rpc_sounds(&mut self, cx: &mut Context<Self>) {
        if self.rpc.sounds.is_empty() {
            return;
        }
        let now = Instant::now();
        self.rpc.sounds_waited |= self.rpc.sounds.iter().any(|(.., until)| now >= *until);
        if !self.soundboard.loaded() && !self.rpc.sounds_waited {
            return;
        }
        for (id, ask, _) in std::mem::take(&mut self.rpc.sounds) {
            let answer = match ask {
                _ if locked() => invalid(codes::UNKNOWN_ERROR, "The app is locked"),
                Ask::PlaySoundboardSound { guild, sound } => {
                    self.rpc_play_sound(&guild, &sound, cx)
                }
                _ => Ok(self
                    .soundboard
                    .all()
                    .map(|sound| {
                        payload::sound(
                            &sound.id,
                            &sound.guild,
                            &sound.name,
                            sound.volume,
                            (sound.emoji_id.as_deref(), sound.emoji_name.as_deref()),
                            None,
                            sound.available,
                        )
                    })
                    .collect()),
            };
            self.rpc_answer(id, answer);
        }
    }

    /// `PLAY_SOUNDBOARD_SOUND`: a sound of the wheel played into the call, with the checks in the official order.
    fn rpc_play_sound(&mut self, guild: &str, sound: &str, cx: &mut Context<Self>) -> Answer {
        if self.call.is_none() {
            return invalid(codes::INVALID_CHANNEL, "Invalid Channel.");
        }
        let ctx = self.soundboard_ctx();
        let found = self
            .soundboard
            .all()
            .find(|known| known.guild == guild && known.id == sound)
            .filter(|known| soundboard::access(known, &ctx) == soundboard::Access::Open)
            .cloned();
        let Some(found) = found else {
            return invalid(codes::INVALID_SOUND, "Invalid Sound.");
        };
        if !self.can_use_soundboard() || self.soundboard_disabled().is_some() {
            return invalid(codes::INVALID_PERMISSIONS, "Invalid Permissions.");
        }
        self.soundboard_click_sound(&found, cx);
        Ok(Value::Null)
    }

    // ---- events ----

    /// Something may have changed: the states somebody follows are compared shortly. Without a connected program this
    /// is one test of an empty field.
    pub(super) fn rpc_touch(&mut self, cx: &mut Context<Self>) {
        let Some(hub) = &self.rpc.hub else {
            return;
        };
        let needed = hub.follows_state()
            || hub.wants(Topic::VoiceChannelSelect)
            || self.rpc.voice.is_some()
            || self.rpc.authorizing.is_some()
            || !self.rpc.waiting.is_empty()
            || !self.rpc.sounds.is_empty();
        if !needed || std::mem::replace(&mut self.rpc.syncing, true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |this, cx| {
                this.rpc.syncing = false;
                this.rpc_sync(cx);
            });
        })
        .detach();
    }

    /// Gives the server every state somebody follows; it tells each program what is new to it.
    fn rpc_sync(&mut self, cx: &mut Context<Self>) {
        if self.rpc.authorizing.is_some() || !self.rpc.waiting.is_empty() {
            self.rpc_authorize_next(cx);
        }
        self.rpc_sounds(cx);
        if !self.rpc.sounds.is_empty() {
            self.rpc_touch(cx);
        }
        let Some(hub) = self.rpc.hub.clone() else {
            return;
        };
        // What the lock hides is told after the unlock, as one change.
        let locked = locked();
        if hub.wants(Topic::VoiceChannelSelect) && !locked {
            let now = self.call.as_ref().map(|call| (call.guild, call.channel));
            let channel = now.map(|(_, channel)| channel);
            if self
                .rpc
                .voice
                .replace(channel)
                .is_some_and(|before| before != channel)
            {
                let guild = now.map(|(guild, _)| guild).filter(|guild| *guild != 0);
                hub.publish(
                    Topic::VoiceChannelSelect,
                    None,
                    &json!({"channel_id": channel.map(|id| id.to_string()),
                        "guild_id": guild.map(|id| id.to_string())}),
                );
            }
        } else if !locked {
            self.rpc.voice = None;
        }
        if self.rpc.devices && hub.wants(Topic::VoiceSettingsUpdate) {
            hub.follow(
                Topic::VoiceSettingsUpdate,
                &self.rpc_voice_settings().json(),
            );
        }
        if hub.wants(Topic::VoiceConnectionStatus) {
            hub.follow(Topic::VoiceConnectionStatus, &self.rpc_voice_connection());
        }
        if locked || !hub.follows_state() {
            return;
        }
        for id in hub.voice_channels() {
            let states = self.rpc_channel(&id).map(|channel| -> Value {
                channel
                    .voice_states
                    .iter()
                    .map(payload::VoiceState::json)
                    .collect()
            });
            hub.voice_states(&id, states.as_ref());
        }
        for id in hub.guilds() {
            let status = self
                .rpc_guild(&id)
                .map(|guild| guild_payload(guild).status_json());
            hub.guild_status(&id, status.as_ref());
        }
    }

    fn rpc_voice_connection(&self) -> Value {
        let Some(call) = &self.call else {
            return payload::voice_connection("DISCONNECTED", "", &[], 0., None);
        };
        let pings: Vec<(u64, f64)> = call.stats.pings().collect();
        payload::voice_connection(
            call.rtc_state.as_str(),
            call.hostname(),
            &pings,
            call.stats.average(),
            call.stats.last(),
        )
    }

    /// `handleSpeaking`: somebody in the channel of the call starts or stops.
    pub(super) fn rpc_speaking(&self, user: Id, speaking: bool) {
        let Some(hub) = &self.rpc.hub else {
            return;
        };
        let topic = if speaking {
            Topic::SpeakingStart
        } else {
            Topic::SpeakingStop
        };
        if !hub.wants(topic) || locked() {
            return;
        }
        if let Some(call) = &self.call {
            let channel = call.channel.to_string();
            let data = json!({"channel_id": channel, "user_id": user.to_string()});
            hub.publish(topic, Some(&channel), &data);
        }
    }

    /// The gateway events that are passed on as they come: a new server or channel, and a revoked token.
    pub(super) fn rpc_on_dispatch(&self, name: &str, data: &Value) {
        let Some(hub) = &self.rpc.hub else {
            return;
        };
        match name {
            "GUILD_CREATE" if hub.wants(Topic::GuildCreate) && !locked() => {
                let id = data["id"].as_str().unwrap_or_default();
                if let Some(guild) = self.rpc_guild(id) {
                    hub.publish(
                        Topic::GuildCreate,
                        None,
                        &json!({"id": id, "name": guild.name}),
                    );
                }
            }
            "CHANNEL_CREATE" if hub.wants(Topic::ChannelCreate) && !locked() => {
                let name = data["name"].as_str().unwrap_or_default();
                let channel = json!({"id": data["id"], "name": name, "type": data["type"]});
                hub.publish(Topic::ChannelCreate, None, &channel);
            }
            "OAUTH2_TOKEN_REVOKE" => {
                if let Some(token) = data["access_token"].as_str() {
                    hub.revoke(token);
                }
            }
            _ => {}
        }
    }
}

fn guild_payload(guild: &dc_state::Guild) -> payload::Guild {
    payload::Guild {
        id: guild.id.to_string(),
        name: guild.name.clone(),
        // `getGuildIconURL(guild, 128)`.
        icon_url: guild.icon.as_ref().map(|hash| {
            format!(
                "https://cdn.discordapp.com/icons/{}/{hash}.webp?size=128",
                guild.id
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deafen_and_mute_are_pressed_only_when_they_differ() {
        let toggles = |args: Value, deaf, mute| voice_toggles(&args, deaf, mute);
        assert_eq!(toggles(json!({}), false, true), (false, false));
        assert_eq!(toggles(json!({"mute": true}), false, false), (false, true));
        assert_eq!(toggles(json!({"mute": true}), false, true), (false, false));
        assert_eq!(toggles(json!({"deaf": true}), false, false), (true, false));
        // Deafened is muted already, so only an unmute presses mute.
        assert_eq!(toggles(json!({"mute": true}), true, false), (false, false));
        assert_eq!(toggles(json!({"mute": false}), true, false), (false, true));
        assert_eq!(
            toggles(json!({"deaf": true, "mute": true}), false, false),
            (true, false)
        );
        assert_eq!(
            toggles(json!({"deaf": false, "mute": false}), true, false),
            (true, false)
        );
    }

    #[test]
    fn only_mute_and_deafen_go_on_while_locked() {
        let set = |args: Value| allowed_while_locked(&Ask::SetVoiceSettings { args });
        assert!(set(json!({"mute": true})) && set(json!({"mute": false, "deaf": false})));
        assert!(!set(json!({"mute": true, "input": {"volume": 0}})));
        for ask in [
            Ask::Guilds,
            Ask::SelectedVoiceChannel,
            Ask::SelectTextChannel { channel: None },
            Ask::SoundboardSounds,
            Ask::ToggleVideo,
            Ask::ToggleScreenshare { pid: None },
        ] {
            assert!(!allowed_while_locked(&ask), "{ask:?}");
        }
    }

    #[test]
    fn a_volume_is_a_percentage_with_two_decimals() {
        assert_eq!([volume(1.), volume(0.1), volume(1.505)], [100., 10., 150.5]);
    }
}

/// A program on an in-memory connection to the real server, answered by a real [`Root`]. No pipe and no network.
#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::*;
    use crate::net::{RequestQueue, Update, request_channel};
    use dc_rpc::{BoxFuture, Config, Decoder, Directory, Opcode, Shared, encode, serve};
    use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, DuplexStream};
    use tokio::sync::{mpsc, watch};

    const ME: Id = 9;
    const FRIEND: Id = 712_004;
    /// Only the volume test changes this one's volume: every test reads the same saved volumes.
    const LOUD: Id = 712_005;
    const GUILD: Id = 712_100;
    const CHAT: Id = 712_101;
    const VOICE: Id = 712_102;
    const HIDDEN: Id = 712_103;
    const DM: Id = 712_140;
    const PATIENCE: Duration = Duration::from_secs(10);

    /// Knows application 100; any token is good for the scopes it names.
    struct Account;

    impl Directory for Account {
        fn application(&self, _: &str) -> BoxFuture<'_, Option<Value>> {
            Box::pin(async { Some(json!({"id": "100", "name": "Deck"})) })
        }
        fn assets(&self, _: &str) -> BoxFuture<'_, Option<Vec<Value>>> {
            Box::pin(async { None })
        }
        fn external_assets(&self, _: &str, _: Vec<String>) -> BoxFuture<'_, Option<Vec<Value>>> {
            Box::pin(async { None })
        }
        fn authorization(&self, token: &str) -> BoxFuture<'_, Option<Value>> {
            let scopes: Vec<&str> = token.split(' ').collect();
            let found = json!({"application": {"id": "100"}, "user": {"id": ME.to_string()},
                "scopes": scopes, "expires": "2027-01-01T00:00:00+00:00"});
            Box::pin(async move { Some(found) })
        }
        fn current_user(&self) -> Option<Value> {
            Some(json!({"id": ME.to_string(), "username": "me"}))
        }
    }

    fn ready() -> Value {
        let allowed = permissions::VIEW_CHANNEL | permissions::CONNECT;
        json!({
            "user": {"id": ME.to_string(), "username": "me"},
            "users": [
                {"id": FRIEND.to_string(), "username": "friend", "global_name": "Friend"},
                {"id": LOUD.to_string(), "username": "loud"},
            ],
            "guilds": [{
                "id": GUILD.to_string(),
                "properties": {"name": "Home", "owner_id": "1", "icon": "abc"},
                "roles": [{"id": GUILD.to_string(), "name": "@everyone",
                    "permissions": allowed.to_string()}],
                "members": [
                    {"user": {"id": ME.to_string(), "username": "me"}, "roles": []},
                    {"user": {"id": FRIEND.to_string(), "username": "friend"}, "roles": [],
                        "nick": "Buddy"},
                ],
                "channels": [
                    {"id": CHAT.to_string(), "type": 0, "name": "chat", "position": 0},
                    {"id": VOICE.to_string(), "type": 2, "name": "Lounge", "position": 1,
                        "bitrate": 96000, "user_limit": 5},
                    {"id": HIDDEN.to_string(), "type": 0, "name": "staff", "position": 2,
                        "permission_overwrites": [{"id": GUILD.to_string(), "type": 0, "allow": "0",
                            "deny": permissions::VIEW_CHANNEL.to_string()}]},
                ],
            }],
            "private_channels": [
                {"id": DM.to_string(), "type": 1, "recipient_ids": [FRIEND.to_string()]},
            ],
        })
    }

    fn voice_state(channel: Option<Id>, self_mute: bool) -> Update {
        Update::Dispatch {
            name: "VOICE_STATE_UPDATE".to_owned(),
            data: json!({"guild_id": GUILD.to_string(), "user_id": FRIEND.to_string(),
                "channel_id": channel.map(|id| id.to_string()), "session_id": "s",
                "self_mute": self_mute, "self_deaf": false, "mute": false, "deaf": false,
                "suppress": false}),
        }
    }

    struct Rig<'a> {
        runtime: tokio::runtime::Runtime,
        events: mpsc::UnboundedReceiver<Event>,
        shared: Arc<Shared>,
        root: Entity<Root>,
        cx: &'a mut VisualTestContext,
        _queue: RequestQueue,
        _stop: watch::Sender<bool>,
        stopped: watch::Receiver<bool>,
        /// The subscriptions the view has heard of.
        subscribed: usize,
    }

    struct Program {
        stream: DuplexStream,
        decoder: Decoder,
    }

    enum Next {
        Event(Event),
        Read(usize),
    }

    impl<'a> Rig<'a> {
        fn new(cx: &'a mut TestAppContext) -> Self {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap();
            let (events_tx, events) = mpsc::unbounded_channel();
            let config = Config {
                throttle_capacity: 10,
                ..Config::default()
            };
            let shared = Arc::new(Shared::new(Arc::new(Account), events_tx, config));
            let (requests, queue) = request_channel();
            let (updates, _) = mpsc::unbounded_channel();
            let cx = cx.add_empty_window();
            let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
            root.update(cx, |root, _| {
                root.stores.dispatch("READY", &ready());
                root.rpc.hub = Some(shared.hub());
            });
            let (stop, stopped) = watch::channel(false);
            Self {
                runtime,
                events,
                shared,
                root,
                cx,
                _queue: queue,
                _stop: stop,
                stopped,
                subscribed: 0,
            }
        }

        /// A program past its handshake.
        fn connect(&mut self) -> Program {
            let (stream, theirs) = tokio::io::duplex(64 * 1024);
            let (shared, stopped) = (self.shared.clone(), self.stopped.clone());
            self.runtime
                .spawn(async move { serve(theirs, &shared, stopped).await });
            let mut program = Program {
                stream,
                decoder: Decoder::default(),
            };
            let hello = json!({"v": 1, "client_id": "100"});
            self.write(&mut program, Opcode::Handshake, &hello);
            assert_eq!(self.message(&mut program)["evt"], "READY");
            program
        }

        fn with(&mut self, scopes: &str) -> Program {
            let mut program = self.connect();
            let reply = self.command(
                &mut program,
                "AUTHENTICATE",
                json!({"access_token": scopes}),
            );
            assert_eq!(reply["evt"], Value::Null, "{reply}");
            program
        }

        fn write(&self, program: &mut Program, opcode: Opcode, message: &Value) {
            self.runtime
                .block_on(program.stream.write_all(&encode(opcode, message)))
                .unwrap();
        }

        fn send(&self, program: &mut Program, request: &Value) {
            self.write(program, Opcode::Frame, request);
        }

        /// Hands an event of the server to the view, as the app's update loop does.
        fn handle(&mut self, event: Event) {
            self.subscribed += usize::from(matches!(event, Event::Subscribed { .. }));
            self.root
                .update(self.cx, |root, cx| root.update(Update::Rpc(event), cx));
            self.settle();
        }

        fn settle(&mut self) {
            self.cx.run_until_parked();
            self.cx.executor().advance_clock(SETTLE * 2);
            self.cx.run_until_parked();
        }

        /// The next message to `program`, while the view handles what the server asks; `None` when it closed.
        fn next(&mut self, program: &mut Program) -> Option<Value> {
            loop {
                if let Some((opcode, message)) = program.decoder.next_frame().unwrap() {
                    return (opcode == Opcode::Frame).then_some(message);
                }
                let events = &mut self.events;
                let next = self.runtime.block_on(async {
                    let mut buffer = [0u8; 4096];
                    tokio::time::timeout(PATIENCE, async {
                        tokio::select! {
                            biased;
                            Some(event) = events.recv() => Next::Event(event),
                            read = program.stream.read(&mut buffer) => {
                                let read = read.unwrap_or(0);
                                program.decoder.push(&buffer[..read]).unwrap();
                                Next::Read(read)
                            }
                        }
                    })
                    .await
                    .expect("an answer in time")
                });
                match next {
                    Next::Event(event) => self.handle(event),
                    Next::Read(0) => return None,
                    Next::Read(_) => {}
                }
            }
        }

        fn message(&mut self, program: &mut Program) -> Value {
            self.next(program).expect("a message")
        }

        /// Handles the server's next event.
        fn event(&mut self) {
            let events = &mut self.events;
            let event = self
                .runtime
                .block_on(async { tokio::time::timeout(PATIENCE, events.recv()).await })
                .expect("an event in time")
                .expect("the server runs");
            self.handle(event);
        }

        /// Handles the server's events until `done`.
        fn until(&mut self, done: impl Fn(&Root) -> bool) {
            while !self.root.read_with(self.cx, |root, _| done(root)) {
                self.event();
            }
        }

        fn command(&mut self, program: &mut Program, cmd: &str, args: Value) -> Value {
            self.send(program, &json!({"cmd": cmd, "args": args, "nonce": "n"}));
            self.message(program)
        }

        fn data(&mut self, program: &mut Program, cmd: &str, args: Value) -> Value {
            let mut reply = self.command(program, cmd, args);
            assert_eq!(reply["evt"], Value::Null, "{reply}");
            reply["data"].take()
        }

        fn error(&mut self, program: &mut Program, cmd: &str, args: Value) -> (i64, String) {
            let reply = self.command(program, cmd, args);
            assert_eq!(reply["evt"], "ERROR", "{reply}");
            let message = reply["data"]["message"].as_str().unwrap().to_owned();
            (reply["data"]["code"].as_i64().unwrap(), message)
        }

        fn subscribe(&mut self, program: &mut Program, topic: Topic, args: Value) {
            let request =
                json!({"cmd": "SUBSCRIBE", "evt": topic.name(), "args": args, "nonce": "s"});
            let before = self.subscribed;
            self.send(program, &request);
            let reply = self.message(program);
            assert_eq!(reply["data"]["evt"], topic.name(), "{reply}");
            while self.subscribed == before {
                self.event();
            }
        }

        fn update(&mut self, update: Update) {
            self.root
                .update(self.cx, |root, cx| root.update(update, cx));
            self.settle();
        }
    }

    #[gpui::test]
    fn servers_and_channels_answer_from_the_account(cx: &mut TestAppContext) {
        let mut rig = Rig::new(cx);
        let deck = &mut rig.with("rpc identify");
        let icon = format!("https://cdn.discordapp.com/icons/{GUILD}/abc.webp?size=128");
        let home = json!({"id": GUILD.to_string(), "name": "Home", "icon_url": icon});
        assert_eq!(
            rig.data(deck, "GET_GUILDS", json!({})),
            json!({"guilds": [home]})
        );
        let guild = rig.data(deck, "GET_GUILD", json!({"guild_id": GUILD.to_string()}));
        assert_eq!(
            (&guild["name"], &guild["members"]),
            (&json!("Home"), &json!([]))
        );
        // The channel the account cannot see is left out.
        let channels = rig.data(deck, "GET_CHANNELS", json!({"guild_id": GUILD.to_string()}));
        assert_eq!(
            channels,
            json!({"channels": [{"id": CHAT.to_string(), "name": "chat", "type": 0},
                {"id": VOICE.to_string(), "name": "Lounge", "type": 2}]})
        );
        assert_eq!(
            rig.error(deck, "GET_CHANNELS", json!({"guild_id": "5"})),
            (4003, "Invalid guild id: 5".to_owned())
        );
        let lounge = rig.data(
            deck,
            "GET_CHANNEL",
            json!({"channel_id": VOICE.to_string()}),
        );
        assert_eq!(
            (
                &lounge["bitrate"],
                &lounge["user_limit"],
                &lounge["guild_id"]
            ),
            (&json!(96000), &json!(5), &json!(GUILD.to_string()))
        );
        // A direct message is shown to `rpc`, and not to a program that may only list servers.
        let direct = json!({"channel_id": DM.to_string()});
        assert_eq!(rig.data(deck, "GET_CHANNEL", direct.clone())["type"], 1);
        let panel = &mut rig.with("guilds");
        assert_eq!(
            rig.error(panel, "GET_CHANNEL", direct),
            (4006, "Invalid scope".to_owned())
        );
        let opened = rig.data(
            deck,
            "SELECT_TEXT_CHANNEL",
            json!({"channel_id": CHAT.to_string()}),
        );
        assert_eq!(opened["name"], "chat");
        let shown = rig
            .root
            .read_with(rig.cx, |root, _| (root.guild, root.channel));
        assert_eq!(shown, (Some(GUILD), Some(CHAT)));
        assert_eq!(
            rig.error(
                deck,
                "SELECT_TEXT_CHANNEL",
                json!({"channel_id": HIDDEN.to_string()})
            ),
            (4005, "No permission to see channel".to_owned())
        );
    }

    #[gpui::test]
    fn the_call_and_its_people_are_told(cx: &mut TestAppContext) {
        let mut rig = Rig::new(cx);
        let deck = &mut rig.with("rpc rpc.voice.read rpc.voice.write");
        assert_eq!(
            rig.data(deck, "GET_SELECTED_VOICE_CHANNEL", json!({})),
            Value::Null
        );
        rig.subscribe(deck, Topic::VoiceChannelSelect, json!({}));
        let here = json!({"channel_id": VOICE.to_string()});
        for topic in [
            Topic::VoiceStateCreate,
            Topic::VoiceStateUpdate,
            Topic::VoiceStateDelete,
            Topic::SpeakingStart,
        ] {
            rig.subscribe(deck, topic, here.clone());
        }
        rig.root.update(rig.cx, |root, cx| {
            root.fake_guild_call(GUILD, VOICE);
            cx.notify();
        });
        rig.settle();
        let selected = rig.message(deck);
        assert_eq!(selected["evt"], "VOICE_CHANNEL_SELECT");
        assert_eq!(
            selected["data"],
            json!({"channel_id": VOICE.to_string(), "guild_id": GUILD.to_string()})
        );

        rig.update(voice_state(Some(VOICE), false));
        let came = rig.message(deck);
        assert_eq!(came["evt"], "VOICE_STATE_CREATE");
        assert_eq!(
            (
                &came["data"]["nick"],
                &came["data"]["user"]["id"],
                &came["data"]["volume"]
            ),
            (&json!("Buddy"), &json!(FRIEND.to_string()), &json!(100))
        );
        // `differenceWith(now, before)` holds the one who came as well.
        assert_eq!(rig.message(deck)["evt"], "VOICE_STATE_UPDATE");
        rig.update(voice_state(Some(VOICE), true));
        let muted = rig.message(deck);
        assert_eq!(muted["evt"], "VOICE_STATE_UPDATE");
        assert_eq!(muted["data"]["voice_state"]["self_mute"], true);

        rig.root
            .update(rig.cx, |root, _| root.rpc_speaking(FRIEND, true));
        let speaks = rig.message(deck);
        assert_eq!(speaks["evt"], "SPEAKING_START");
        assert_eq!(speaks["data"]["user_id"], FRIEND.to_string());

        let call = rig.data(deck, "GET_SELECTED_VOICE_CHANNEL", json!({}));
        assert_eq!(call["name"], "Lounge");
        assert_eq!(call["voice_states"][0]["nick"], "Buddy");
        // The account sits in the call: another channel needs `force`, and a text channel is none.
        assert_eq!(
            rig.error(
                deck,
                "SELECT_VOICE_CHANNEL",
                json!({"channel_id": CHAT.to_string()})
            )
            .0,
            5003
        );
        assert_eq!(
            rig.error(
                deck,
                "SELECT_VOICE_CHANNEL",
                json!({"channel_id": CHAT.to_string(), "force": true})
            ),
            (4005, "Channel is not a voice channel".to_owned())
        );

        rig.update(voice_state(None, true));
        let left = rig.message(deck);
        assert_eq!(left["evt"], "VOICE_STATE_DELETE");
    }

    #[gpui::test]
    fn a_persons_volume_and_the_settings_are_told(cx: &mut TestAppContext) {
        let mut rig = Rig::new(cx);
        let deck = &mut rig.with("rpc rpc.voice.read rpc.voice.write");
        let loud = LOUD.to_string();
        let set = rig.data(
            deck,
            "SET_USER_VOICE_SETTINGS",
            json!({"user_id": loud, "volume": 50, "mute": true}),
        );
        assert_eq!((&set["volume"], &set["mute"]), (&json!(50), &json!(true)));
        let kept = rig
            .root
            .read_with(rig.cx, |root, _| root.rpc_user_mix(LOUD));
        assert_eq!(kept, (0.5, true));
        for id in [ME.to_string(), "5".to_owned()] {
            assert_eq!(
                rig.error(
                    deck,
                    "SET_USER_VOICE_SETTINGS",
                    json!({"user_id": id, "volume": 50})
                ),
                (4010, format!("Invalid user id: {id}"))
            );
        }
        rig.root.update(rig.cx, |root, _| root.self_deaf = false);
        let settings = rig.data(deck, "GET_VOICE_SETTINGS", json!({}));
        assert_eq!(settings["deaf"], false);
        assert_eq!(settings["input"]["available_devices"][0]["id"], "default");
        rig.subscribe(deck, Topic::VoiceSettingsUpdate, json!({}));
        assert_eq!(rig.message(deck)["evt"], "VOICE_SETTINGS_UPDATE");
        rig.root.update(rig.cx, |root, cx| {
            root.self_deaf = true;
            cx.notify();
        });
        rig.settle();
        let changed = rig.message(deck);
        assert_eq!(changed["evt"], "VOICE_SETTINGS_UPDATE");
        assert_eq!(changed["data"]["deaf"], true);
    }

    #[gpui::test]
    fn the_soundboard_answers_once_its_sounds_are_there(cx: &mut TestAppContext) {
        let mut rig = Rig::new(cx);
        let deck = &mut rig.connect();
        rig.send(
            deck,
            &json!({"cmd": "GET_SOUNDBOARD_SOUNDS", "args": {}, "nonce": "n"}),
        );
        rig.until(|root| !root.rpc.sounds.is_empty());
        let sound = json!([{"sound_id": "1", "name": "quack", "volume": 1.0, "available": true}]);
        rig.root.update(rig.cx, |root, cx| {
            root.soundboard_fetched("soundboard:defaults", &sound, cx);
        });
        rig.update(Update::Dispatch {
            name: "SOUNDBOARD_SOUNDS".to_owned(),
            data: json!({"guild_id": GUILD.to_string(), "soundboard_sounds": []}),
        });
        let sounds = rig.message(deck);
        assert_eq!(sounds["data"][0]["name"], "quack", "{sounds}");
        assert_eq!(sounds["data"][0]["guild_id"], "0");
        rig.root
            .read_with(rig.cx, |root, _| assert!(root.rpc.sounds.is_empty()));
    }

    /// One window at a time, each request gets its own answer, and a program that leaves takes its window along.
    #[gpui::test]
    fn authorize_waits_for_the_person(cx: &mut TestAppContext) {
        let mut rig = Rig::new(cx);
        let ask = json!({"cmd": "AUTHORIZE", "nonce": "a",
            "args": {"client_id": "100", "scopes": ["rpc", "identify"]}});
        let first = &mut rig.connect();
        let second = &mut rig.connect();
        let mut third = rig.connect();
        rig.send(first, &ask);
        rig.until(|root| root.rpc.authorizing == Some(1));
        rig.send(second, &ask);
        rig.until(|root| root.rpc.waiting.len() == 1);
        rig.root.update(rig.cx, |root, cx| {
            assert!(root.oauth_is_rpc(1), "the open window stays");
            root.oauth_close(cx);
        });
        rig.settle();
        let cancelled = rig.message(first);
        assert_eq!(cancelled["evt"], "ERROR");
        assert_eq!(cancelled["data"]["code"], 5000);
        rig.root.update(rig.cx, |root, cx| {
            assert!(root.oauth_is_rpc(2), "the next one opens");
            let granted =
                json!({"ok": true, "body": {"location": "https://example.com/?code=xyz"}});
            root.oauth_fetched("oauth-post", "rpc-1", &granted, cx);
            assert!(
                root.oauth_is_rpc(2),
                "a late answer of the closed window is dropped"
            );
            root.oauth_fetched("oauth-post", "rpc-2", &granted, cx);
        });
        assert_eq!(rig.message(second)["data"], json!({"code": "xyz"}));

        rig.send(&mut third, &ask);
        rig.until(|root| root.rpc.authorizing == Some(3));
        drop(third);
        rig.until(|root| root.rpc.authorizing.is_none());
        rig.root
            .read_with(rig.cx, |root, _| assert!(root.activities.oauth.is_none()));
    }

    /// The lock of the PasscodeLock plugin: what the account holds stays hidden, and the events are caught up on.
    #[gpui::test]
    fn a_locked_app_tells_nothing_of_the_account(cx: &mut TestAppContext) {
        use crate::plugins::passcode_lock::{set_locked, test_lock};
        let _held = test_lock();
        let mut rig = Rig::new(cx);
        let deck = &mut rig.with("rpc rpc.voice.read");
        let here = json!({"channel_id": VOICE.to_string()});
        rig.subscribe(deck, Topic::VoiceStateCreate, here.clone());
        set_locked(true);
        assert_eq!(
            rig.error(deck, "GET_GUILDS", json!({})),
            (1000, "The app is locked".to_owned())
        );
        rig.data(deck, "GET_VOICE_SETTINGS", json!({}));
        rig.update(voice_state(Some(VOICE), false));
        rig.send(
            deck,
            &json!({"cmd": "GET_CHANNEL", "args": here, "nonce": "locked"}),
        );
        // The answer comes next: no event was sent before it.
        assert_eq!(rig.message(deck)["nonce"], "locked");
        set_locked(false);
        rig.root.update(rig.cx, |_, cx| cx.notify());
        rig.settle();
        assert_eq!(rig.message(deck)["evt"], "VOICE_STATE_CREATE");
    }

    #[gpui::test]
    fn a_revoked_token_ends_its_connection(cx: &mut TestAppContext) {
        let mut rig = Rig::new(cx);
        let deck = &mut rig.with("rpc");
        rig.update(Update::Dispatch {
            name: "OAUTH2_TOKEN_REVOKE".to_owned(),
            data: json!({"access_token": "rpc"}),
        });
        assert_eq!(rig.next(deck), None);
    }

    /// Without a program nothing is scheduled or compared, and one that follows nothing costs no sync either.
    #[gpui::test]
    fn nothing_is_compared_while_nobody_follows(cx: &mut TestAppContext) {
        let mut rig = Rig::new(cx);
        let hub = rig.root.update(rig.cx, |root, _| root.rpc.hub.take());
        rig.root.update(rig.cx, |root, cx| {
            root.update(voice_state(Some(VOICE), false), cx);
            assert!(!root.rpc.syncing && !root.rpc.watching);
            root.rpc.hub = hub;
        });
        let deck = &mut rig.with("rpc rpc.voice.read");
        rig.root.update(rig.cx, |root, cx| {
            root.update(voice_state(None, false), cx);
            assert!(!root.rpc.syncing);
        });
        rig.subscribe(
            deck,
            Topic::VoiceStateCreate,
            json!({"channel_id": VOICE.to_string()}),
        );
        rig.root.update(rig.cx, |root, cx| {
            root.update(voice_state(Some(VOICE), false), cx);
            assert!(root.rpc.syncing);
        });
    }
}
