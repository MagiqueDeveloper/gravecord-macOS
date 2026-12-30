//! What each command and event needs (`scope` of the tables in module 596339) and the check of module 722306. A
//! command or event that is not listed here is answered as one whose scope the connection lacks.

use std::collections::HashSet;

/// `RPC_LOCAL_SCOPE` (`hj` in module 613057): every pipe client has it, no web page does.
const LOCAL: &str = "RPC_LOCAL_SCOPE";
const RPC: &str = "rpc";
const RPC_ACTIVITIES_WRITE: &str = "rpc.activities.write";
const RPC_VOICE_READ: &str = "rpc.voice.read";
const RPC_VOICE_WRITE: &str = "rpc.voice.write";
const RPC_VIDEO_WRITE: &str = "rpc.video.write";
const RPC_SCREENSHARE_WRITE: &str = "rpc.screenshare.write";
const GUILDS: &str = "guilds";
const GUILDS_CHANNELS_READ: &str = "guilds.channels.read";
const DM_CHANNELS_READ: &str = "dm_channels.read";

/// `$any` and `$all` of the tables; `Open` is a command without a scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rule {
    Open,
    Any(&'static [&'static str]),
    All(&'static [&'static str]),
}

/// The scopes a connection holds: the local one from its transport, the others from its access token.
#[derive(Debug, Default)]
pub(crate) struct Scopes {
    local: bool,
    granted: HashSet<String>,
}

impl Scopes {
    /// `sq` of module 90924: a client without an origin (the pipe) gets the local scope, a page gets nothing.
    pub fn new(local: bool) -> Self {
        Self {
            local,
            granted: HashSet::new(),
        }
    }

    pub fn grant(&mut self, scopes: impl IntoIterator<Item = String>) {
        self.granted.extend(scopes);
    }

    fn holds(&self, scope: &str) -> bool {
        if scope == LOCAL {
            self.local
        } else {
            self.granted.contains(scope)
        }
    }

    pub fn allow(&self, rule: Rule) -> bool {
        match rule {
            Rule::Open => true,
            Rule::Any(scopes) => scopes.iter().any(|scope| self.holds(scope)),
            Rule::All(scopes) => scopes.iter().all(|scope| self.holds(scope)),
        }
    }

    /// Whether `GET_CHANNEL` may show a direct message.
    pub fn reads_private_channels(&self) -> bool {
        self.holds(RPC) || self.holds(DM_CHANNELS_READ)
    }
}

/// The scope rule of a command this server answers, `None` for any other. `sdk.social_layer` and `bot` are left out:
/// the official client gives a token with only those a reduced view or nothing at all outside embedded apps.
pub(crate) fn command(name: &str) -> Option<Rule> {
    Some(match name {
        "AUTHORIZE" | "AUTHENTICATE" | "SUBSCRIBE" | "UNSUBSCRIBE" => Rule::Open,
        "SET_ACTIVITY" => Rule::Any(&[RPC, RPC_ACTIVITIES_WRITE, LOCAL]),
        "GET_SELECTED_VOICE_CHANNEL" | "GET_VOICE_SETTINGS" => Rule::Any(&[RPC, RPC_VOICE_READ]),
        "SET_VOICE_SETTINGS" | "SET_USER_VOICE_SETTINGS" => Rule::Any(&[RPC, RPC_VOICE_WRITE]),
        "SELECT_VOICE_CHANNEL" | "SELECT_TEXT_CHANNEL" | "GET_GUILD" | "GET_GUILDS"
        | "GET_CHANNELS" => Rule::Any(&[RPC]),
        "GET_CHANNEL" => Rule::Any(&[RPC, GUILDS, GUILDS_CHANNELS_READ]),
        "GET_SOUNDBOARD_SOUNDS" => Rule::Any(&[RPC, LOCAL]),
        "PLAY_SOUNDBOARD_SOUND" => Rule::All(&[RPC, RPC_VOICE_WRITE]),
        "TOGGLE_VIDEO" => Rule::All(&[RPC, RPC_VIDEO_WRITE]),
        "TOGGLE_SCREENSHARE" => Rule::All(&[RPC, RPC_SCREENSHARE_WRITE]),
        _ => return None,
    })
}

/// An event a client can subscribe to here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Topic {
    GuildStatus,
    VoiceStateCreate,
    VoiceStateUpdate,
    VoiceStateDelete,
    VoiceConnectionStatus,
    VoiceSettingsUpdate,
    SpeakingStart,
    SpeakingStop,
    GuildCreate,
    ChannelCreate,
    VoiceChannelSelect,
}

impl Topic {
    pub(crate) const COUNT: usize = 11;

    pub(crate) const ALL: [Self; Self::COUNT] = [
        Self::GuildStatus,
        Self::VoiceStateCreate,
        Self::VoiceStateUpdate,
        Self::VoiceStateDelete,
        Self::VoiceConnectionStatus,
        Self::VoiceSettingsUpdate,
        Self::SpeakingStart,
        Self::SpeakingStop,
        Self::GuildCreate,
        Self::ChannelCreate,
        Self::VoiceChannelSelect,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::GuildStatus => "GUILD_STATUS",
            Self::VoiceStateCreate => "VOICE_STATE_CREATE",
            Self::VoiceStateUpdate => "VOICE_STATE_UPDATE",
            Self::VoiceStateDelete => "VOICE_STATE_DELETE",
            Self::VoiceConnectionStatus => "VOICE_CONNECTION_STATUS",
            Self::VoiceSettingsUpdate => "VOICE_SETTINGS_UPDATE",
            Self::SpeakingStart => "SPEAKING_START",
            Self::SpeakingStop => "SPEAKING_STOP",
            Self::GuildCreate => "GUILD_CREATE",
            Self::ChannelCreate => "CHANNEL_CREATE",
            Self::VoiceChannelSelect => "VOICE_CHANNEL_SELECT",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|topic| topic.name() == name)
    }

    pub(crate) fn rule(self) -> Rule {
        match self {
            Self::GuildStatus | Self::GuildCreate | Self::ChannelCreate | Self::VoiceChannelSelect => {
                Rule::Any(&[RPC])
            }
            Self::VoiceStateCreate
            | Self::VoiceStateUpdate
            | Self::VoiceStateDelete
            | Self::VoiceConnectionStatus
            | Self::VoiceSettingsUpdate => Rule::Any(&[RPC, RPC_VOICE_READ]),
            Self::SpeakingStart | Self::SpeakingStop => Rule::Any(&[RPC, RPC_VOICE_READ, LOCAL]),
        }
    }

    /// The argument that must name something (`true`) or may (`false`), as the event's validation asks.
    pub(crate) fn argument(self) -> Option<(&'static str, bool)> {
        match self {
            Self::GuildStatus => Some(("guild_id", true)),
            Self::VoiceStateCreate | Self::VoiceStateUpdate | Self::VoiceStateDelete => {
                Some(("channel_id", true))
            }
            Self::SpeakingStart | Self::SpeakingStop => Some(("channel_id", false)),
            _ => None,
        }
    }

    /// Events with an `update` function in the official table: they follow a state instead of being dispatched.
    pub(crate) fn follows_state(self) -> bool {
        matches!(
            self,
            Self::GuildStatus
                | Self::VoiceStateCreate
                | Self::VoiceStateUpdate
                | Self::VoiceStateDelete
                | Self::VoiceConnectionStatus
                | Self::VoiceSettingsUpdate
        )
    }
}

/// The other events of the official table (module 596339 `yD` and the tables beside it): known, but not sent here.
/// The message events and `NOTIFICATION_CREATE` carry the text as a parsed tree (`content_parsed` of module 448875),
/// which nothing here can build.
pub(crate) const OTHER_EVENTS: &[&str] = &[
    "ACTIVITY_INSTANCE_PARTICIPANTS_UPDATE",
    "ACTIVITY_INVITE",
    "ACTIVITY_JOIN",
    "ACTIVITY_JOIN_REQUEST",
    "ACTIVITY_LAYOUT_MODE_UPDATE",
    "ACTIVITY_PIP_MODE_UPDATE",
    "ACTIVITY_SPECTATE",
    "AUTHORIZE_REQUEST",
    "CLIENT_VOICE_SETTINGS_UPDATE",
    "CURRENT_GUILD_MEMBER_UPDATE",
    "CURRENT_USER_UPDATE",
    "DISCORD_ENV_UPDATE",
    "ENTITLEMENT_CREATE",
    "ENTITLEMENT_DELETE",
    "FRAME_DEEP_LINK",
    "FRAME_LAYOUT_MODE_UPDATE",
    "GAME_JOIN",
    "GAME_SPECTATE",
    "MESSAGE_CREATE",
    "MESSAGE_DELETE",
    "MESSAGE_UPDATE",
    "NOTIFICATION_CREATE",
    "ORIENTATION_UPDATE",
    "OVERLAY_UPDATE",
    "QUEST_ENROLLMENT_STATUS_UPDATE",
    "RELATIONSHIP_UPDATE",
    "SCREENSHARE_STATE_UPDATE",
    "SCREEN_CAPTURE_STATE_UPDATE",
    "THERMAL_STATE_UPDATE",
    "VIDEO_STATE_UPDATE",
    "VOICE_SESSION_PARTICIPANTS_UPDATE",
    "VOICE_SESSION_SPEAKING_START",
    "VOICE_SESSION_SPEAKING_STOP",
    "VOICE_SETTINGS_UPDATE_2",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::COMMANDS;

    fn token(scopes: &[&str]) -> Scopes {
        let mut held = Scopes::new(true);
        held.grant(scopes.iter().map(|scope| (*scope).to_owned()));
        held
    }

    #[test]
    fn a_pipe_client_without_a_token_reaches_only_what_the_local_scope_gives() {
        let local = Scopes::new(true);
        let open: Vec<&str> = COMMANDS
            .iter()
            .copied()
            .filter(|name| command(name).is_some_and(|rule| local.allow(rule)))
            .collect();
        assert_eq!(
            open,
            [
                "AUTHORIZE",
                "AUTHENTICATE",
                "SUBSCRIBE",
                "UNSUBSCRIBE",
                "SET_ACTIVITY",
                "GET_SOUNDBOARD_SOUNDS"
            ]
        );
        let events: Vec<&str> = Topic::ALL
            .into_iter()
            .filter(|topic| local.allow(topic.rule()))
            .map(Topic::name)
            .collect();
        assert_eq!(events, ["SPEAKING_START", "SPEAKING_STOP"]);
    }

    #[test]
    fn a_page_without_a_token_reaches_nothing_with_a_scope() {
        let page = Scopes::new(false);
        for name in COMMANDS {
            if let Some(rule) = command(name) {
                assert_eq!(page.allow(rule), rule == Rule::Open, "{name}");
            }
        }
        assert!(Topic::ALL.into_iter().all(|topic| !page.allow(topic.rule())));
        // A token cannot name the local scope.
        let mut page = Scopes::new(false);
        page.grant([LOCAL.to_owned()]);
        assert!(!page.allow(Rule::Any(&[LOCAL])));
    }

    #[test]
    fn each_command_needs_the_scopes_of_the_official_table() {
        let allowed = |scopes: &[&str], name: &str| token(scopes).allow(command(name).unwrap());
        assert!(allowed(&["rpc.voice.read"], "GET_VOICE_SETTINGS"));
        assert!(!allowed(&["rpc.voice.read"], "SET_VOICE_SETTINGS"));
        assert!(allowed(&["rpc.voice.write"], "SET_USER_VOICE_SETTINGS"));
        assert!(!allowed(&["rpc.voice.write"], "GET_SELECTED_VOICE_CHANNEL"));
        assert!(!allowed(&["rpc.voice.read", "rpc.voice.write"], "SELECT_VOICE_CHANNEL"));
        assert!(allowed(&["guilds"], "GET_CHANNEL"));
        assert!(!allowed(&["guilds"], "GET_GUILDS"));
        // `$all`: `rpc` alone is not enough.
        for (name, second) in [
            ("PLAY_SOUNDBOARD_SOUND", "rpc.voice.write"),
            ("TOGGLE_VIDEO", "rpc.video.write"),
            ("TOGGLE_SCREENSHARE", "rpc.screenshare.write"),
        ] {
            assert!(!allowed(&["rpc"], name), "{name}");
            assert!(!allowed(&[second], name), "{name}");
            assert!(allowed(&["rpc", second], name), "{name}");
        }
        assert!(!token(&["identify"]).allow(Topic::VoiceStateUpdate.rule()));
    }

    #[test]
    fn every_listed_command_and_event_is_an_official_one() {
        assert!(Topic::ALL.iter().all(|topic| !OTHER_EVENTS.contains(&topic.name())));
        assert!(Topic::ALL.iter().enumerate().all(|(at, topic)| *topic as usize == at));
        assert_eq!(COMMANDS.iter().filter(|name| command(name).is_some()).count(), 19);
    }
}
