//! The objects the commands and events carry, field for field as the official client builds them, and the checks of
//! the commands that pick a channel. The app fills the structs from its stores.

use crate::{RpcError, codes};
use serde_json::{Value, json};

/// Channel types with a voice call (`gV` of module 95701): direct messages, groups, voice, Stage and threads.
const VOICE_KINDS: &[u64] = &[1, 2, 3, 11, 12, 13];
/// Channel types with a chat of their own (`pQ` of module 95701).
const TEXT_KINDS: &[u64] = &[0, 1, 3, 5, 10, 11, 12, 21];

/// One person of a voice channel (`qG` of module 90924).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VoiceState {
    /// The name shown in that channel.
    pub nick: String,
    /// Muted here by the account, not for everybody.
    pub local_mute: bool,
    /// 100 is unchanged.
    pub volume: f64,
    pub mute: bool,
    pub deaf: bool,
    pub self_mute: bool,
    pub self_deaf: bool,
    pub suppress: bool,
    /// The user object of module 639621.
    pub user: Value,
}

/// The balance of a person's voice (`getLocalPan`): nothing here moves it from the middle.
fn pan() -> Value {
    json!({"left": 1, "right": 1})
}

/// A number as JavaScript prints it: a whole one has no fraction.
pub fn number(value: f64) -> Value {
    if value.fract() == 0. && value.abs() < 9e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

impl VoiceState {
    pub fn json(&self) -> Value {
        json!({
            "nick": self.nick,
            "mute": self.local_mute,
            "volume": number(self.volume),
            "pan": pan(),
            "voice_state": {
                "mute": self.mute,
                "deaf": self.deaf,
                "self_mute": self.self_mute,
                "self_deaf": self.self_deaf,
                "suppress": self.suppress,
            },
            "user": self.user,
        })
    }
}

/// A channel (`SN` of module 90924). `messages` is always empty: the messages carry a parsed text this server does
/// not build.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub kind: u64,
    pub topic: String,
    pub bitrate: u64,
    pub user_limit: u64,
    pub guild: Option<String>,
    pub position: i64,
    pub voice_states: Vec<VoiceState>,
}

impl Channel {
    pub fn json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "type": self.kind,
            "topic": self.topic,
            "bitrate": self.bitrate,
            "user_limit": self.user_limit,
            "guild_id": self.guild,
            "position": self.position,
            "messages": [],
            "voice_states": self.voice_states.iter().map(VoiceState::json).collect::<Vec<_>>(),
        })
    }
}

/// A server in `GET_GUILDS` and `GUILD_STATUS`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Guild {
    pub id: String,
    pub name: String,
    /// The icon at size 128.
    pub icon_url: Option<String>,
}

impl Guild {
    pub fn json(&self) -> Value {
        json!({"id": self.id, "name": self.name, "icon_url": self.icon_url})
    }

    /// `GET_GUILD`.
    pub fn detailed_json(&self, vanity_url_code: Option<&str>) -> Value {
        json!({"id": self.id, "name": self.name, "icon_url": self.icon_url, "members": [],
            "vanity_url_code": vanity_url_code})
    }

    /// `GUILD_STATUS`.
    pub fn status_json(&self) -> Value {
        json!({"guild": self.json(), "online": 0})
    }
}

/// One side of the audio settings: its devices as (id, name), the chosen one and the volume (100 is unchanged).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioSide {
    pub devices: Vec<(String, String)>,
    pub device: String,
    pub volume: f64,
}

impl AudioSide {
    fn json(&self) -> Value {
        let devices: Vec<Value> = self
            .devices
            .iter()
            .map(|(id, name)| json!({"id": id, "name": name}))
            .collect();
        json!({"available_devices": devices, "device_id": self.device, "volume": number(self.volume)})
    }
}

/// The voice settings (`BB` of module 90924, `l6` of module 546983).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VoiceSettings {
    pub input: AudioSide,
    pub output: AudioSide,
    pub push_to_talk: bool,
    pub auto_threshold: bool,
    pub threshold: f64,
    /// The push to talk keys: type, code and name.
    pub shortcut: Vec<(u32, u32, String)>,
    pub delay: f64,
    pub automatic_gain_control: bool,
    pub echo_cancellation: bool,
    pub noise_suppression: bool,
    pub qos: bool,
    pub silence_warning: bool,
    pub deaf: bool,
    pub mute: bool,
}

impl VoiceSettings {
    pub fn json(&self) -> Value {
        let shortcut: Vec<Value> = self
            .shortcut
            .iter()
            .map(|(kind, code, name)| json!({"type": kind, "code": code, "name": name}))
            .collect();
        json!({
            "input": self.input.json(),
            "output": self.output.json(),
            "mode": {
                "type": if self.push_to_talk { "PUSH_TO_TALK" } else { "VOICE_ACTIVITY" },
                "auto_threshold": self.auto_threshold,
                "threshold": number(self.threshold),
                "shortcut": shortcut,
                "delay": number(self.delay),
            },
            "automatic_gain_control": self.automatic_gain_control,
            "echo_cancellation": self.echo_cancellation,
            "noise_suppression": self.noise_suppression,
            "qos": self.qos,
            "silence_warning": self.silence_warning,
            "deaf": self.deaf,
            "mute": self.mute,
        })
    }
}

/// The reply of `SET_USER_VOICE_SETTINGS`.
pub fn user_voice_settings(user: &str, volume: f64, mute: bool) -> Value {
    json!({"user_id": user, "pan": pan(), "volume": number(volume), "mute": mute})
}

/// `VOICE_CONNECTION_STATUS`. `state` is the RTC state's official name and `hostname` is empty without a call; pings
/// are (milliseconds since 1970, value).
pub fn voice_connection(
    state: &str,
    hostname: &str,
    pings: &[(u64, f64)],
    average: f64,
    last: Option<f64>,
) -> Value {
    // `SK` of module 90924.
    let state = match state {
        "RTC_CONNECTED" => "VOICE_CONNECTED",
        "RTC_CONNECTING" => "VOICE_CONNECTING",
        "RTC_DISCONNECTED" => "VOICE_DISCONNECTED",
        other => other,
    };
    let pings: Vec<Value> = pings
        .iter()
        .map(|(time, value)| json!({"time": time, "value": number(*value)}))
        .collect();
    let mut out = json!({"state": state, "hostname": hostname, "pings": pings, "average_ping": number(average)});
    if let Some(last) = last {
        out["last_ping"] = number(last);
    }
    out
}

/// A sound (`A2` of module 807348); a default sound's server is "0".
pub fn sound(
    id: &str,
    guild: &str,
    name: &str,
    volume: f64,
    emoji: (Option<&str>, Option<&str>),
    user: Option<&str>,
    available: bool,
) -> Value {
    let mut out = json!({"name": name, "volume": number(volume), "available": available, "sound_id": id,
        "guild_id": guild, "emoji_id": emoji.0, "emoji_name": emoji.1});
    if let Some(user) = user {
        out["user_id"] = json!(user);
    }
    out
}

/// What the checks of `SELECT_VOICE_CHANNEL` and `SELECT_TEXT_CHANNEL` read of the asked channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub kind: u64,
    pub in_guild: bool,
    /// Nobody more fits in (`Pd` of module 147036).
    pub full: bool,
    pub can_connect: bool,
    pub can_view: bool,
}

pub fn invalid_channel(id: &str) -> RpcError {
    RpcError::new(codes::INVALID_CHANNEL, format!("Invalid channel id: {id}"))
}

pub fn invalid_guild(id: &str) -> RpcError {
    RpcError::new(codes::INVALID_GUILD, format!("Invalid guild id: {id}"))
}

/// The checks of `SELECT_VOICE_CHANNEL` in their order; `current` is the channel the account is in.
pub fn check_voice_target(
    id: &str,
    current: Option<&str>,
    force: bool,
    target: Option<Target>,
) -> Result<(), RpcError> {
    if current.is_some_and(|current| current != id) && !force {
        return Err(RpcError::new(
            codes::SELECT_VOICE_FORCE_REQUIRED,
            "User is already joined to a voice channel.",
        ));
    }
    let target = target.ok_or_else(|| invalid_channel(id))?;
    if !VOICE_KINDS.contains(&target.kind) {
        return Err(RpcError::new(
            codes::INVALID_CHANNEL,
            "Channel is not a voice channel",
        ));
    }
    if target.in_guild && target.full {
        return Err(RpcError::new(codes::INVALID_CHANNEL, "Channel is full"));
    }
    if target.in_guild && !target.can_connect {
        return Err(RpcError::new(
            codes::INVALID_PERMISSIONS,
            "Connect permission required to join channel",
        ));
    }
    Ok(())
}

/// The checks of `SELECT_TEXT_CHANNEL` in their order.
pub fn check_text_target(id: &str, target: Option<Target>) -> Result<(), RpcError> {
    let target = target.ok_or_else(|| invalid_channel(id))?;
    if !TEXT_KINDS.contains(&target.kind) {
        return Err(RpcError::new(
            codes::INVALID_CHANNEL,
            "Channel is not a text channel",
        ));
    }
    if target.in_guild && !target.can_view {
        return Err(RpcError::new(
            codes::INVALID_CHANNEL,
            "No permission to see channel",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_and_its_people_have_the_official_shape() {
        let channel = Channel {
            id: "5".into(),
            name: "Lounge".into(),
            kind: 2,
            bitrate: 64000,
            guild: Some("1".into()),
            position: 3,
            voice_states: vec![VoiceState {
                nick: "Al".into(),
                volume: 100.,
                self_mute: true,
                user: json!({"id": "9"}),
                ..VoiceState::default()
            }],
            ..Channel::default()
        };
        assert_eq!(
            channel.json(),
            json!({"id": "5", "name": "Lounge", "type": 2, "topic": "", "bitrate": 64000, "user_limit": 0,
                "guild_id": "1", "position": 3, "messages": [], "voice_states": [{
                    "nick": "Al", "mute": false, "volume": 100, "pan": {"left": 1, "right": 1},
                    "voice_state": {"mute": false, "deaf": false, "self_mute": true, "self_deaf": false,
                        "suppress": false},
                    "user": {"id": "9"}}]})
        );
    }

    #[test]
    fn settings_connection_and_sounds_have_the_official_shape() {
        let settings = VoiceSettings {
            input: AudioSide {
                devices: vec![("default".into(), "Default".into())],
                device: "default".into(),
                volume: 87.5,
            },
            push_to_talk: true,
            threshold: -60.,
            shortcut: vec![(0, 65, "a".into())],
            delay: 20.,
            ..VoiceSettings::default()
        };
        assert_eq!(
            settings.json(),
            json!({"input": {"available_devices": [{"id": "default", "name": "Default"}],
                    "device_id": "default", "volume": 87.5},
                "output": {"available_devices": [], "device_id": "", "volume": 0},
                "mode": {"type": "PUSH_TO_TALK", "auto_threshold": false, "threshold": -60,
                    "shortcut": [{"type": 0, "code": 65, "name": "a"}], "delay": 20},
                "automatic_gain_control": false, "echo_cancellation": false, "noise_suppression": false,
                "qos": false, "silence_warning": false, "deaf": false, "mute": false})
        );
        assert_eq!(
            voice_connection("RTC_CONNECTED", "a.discord.media", &[(7, 31.)], 31., Some(31.)),
            json!({"state": "VOICE_CONNECTED", "hostname": "a.discord.media",
                "pings": [{"time": 7, "value": 31}], "average_ping": 31, "last_ping": 31})
        );
        assert_eq!(voice_connection("NO_ROUTE", "", &[], 0., None)["state"], "NO_ROUTE");
        assert_eq!(
            sound("1", "0", "quack", 1., (None, Some("🦆")), None, true),
            json!({"name": "quack", "volume": 1, "available": true, "sound_id": "1", "guild_id": "0",
                "emoji_id": null, "emoji_name": "🦆"})
        );
        let guild = Guild {
            id: "1".into(),
            name: "Home".into(),
            icon_url: None,
        };
        assert_eq!(
            guild.detailed_json(None),
            json!({"id": "1", "name": "Home", "icon_url": null, "members": [], "vanity_url_code": null})
        );
        assert_eq!(
            guild.status_json(),
            json!({"guild": {"id": "1", "name": "Home", "icon_url": null}, "online": 0})
        );
        assert_eq!(
            user_voice_settings("4", 150., true),
            json!({"user_id": "4", "pan": {"left": 1, "right": 1}, "volume": 150, "mute": true})
        );
    }

    #[test]
    fn a_voice_channel_is_checked_in_the_official_order() {
        let open = Target {
            kind: 2,
            in_guild: true,
            can_connect: true,
            ..Target::default()
        };
        let error = |current, force, target| {
            check_voice_target("5", current, force, target)
                .err()
                .map(|error| (error.code, error.message))
        };
        assert_eq!(error(None, false, Some(open)), None);
        assert_eq!(error(Some("5"), false, Some(open)), None);
        assert_eq!(error(Some("6"), true, Some(open)), None);
        // The force check comes before the channel is looked up.
        assert_eq!(
            error(Some("6"), false, None),
            Some((5003, "User is already joined to a voice channel.".into()))
        );
        assert_eq!(error(None, false, None), Some((4005, "Invalid channel id: 5".into())));
        let text = Target { kind: 0, ..open };
        assert_eq!(
            error(None, false, Some(text)),
            Some((4005, "Channel is not a voice channel".into()))
        );
        let full = Target {
            full: true,
            can_connect: false,
            ..open
        };
        assert_eq!(error(None, false, Some(full)), Some((4005, "Channel is full".into())));
        let closed = Target {
            can_connect: false,
            ..open
        };
        assert_eq!(
            error(None, false, Some(closed)),
            Some((4006, "Connect permission required to join channel".into()))
        );
        // A direct message has neither limit.
        let direct = Target {
            kind: 1,
            ..Target::default()
        };
        assert_eq!(error(None, false, Some(direct)), None);
    }

    #[test]
    fn a_text_channel_is_checked_in_the_official_order() {
        let error = |target| check_text_target("5", target).err().map(|error| error.message);
        let seen = Target {
            in_guild: true,
            can_view: true,
            ..Target::default()
        };
        assert_eq!(error(Some(seen)), None);
        assert_eq!(error(None), Some("Invalid channel id: 5".into()));
        assert_eq!(
            error(Some(Target { kind: 2, ..seen })),
            Some("Channel is not a text channel".into())
        );
        assert_eq!(
            error(Some(Target {
                can_view: false,
                ..seen
            })),
            Some("No permission to see channel".into())
        );
    }
}
