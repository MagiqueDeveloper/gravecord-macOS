//! What each message type draws. Port of the message type enum (module 448761), the system message table `ls` in
//! module 117096 and the thread starter component `n$` in module 891522. Each line is the catalog message its handler
//! formats (`intl.format(key, values)`), in the interface locale.
//!
//! The official client sends every type that is not a user message (`USER_MESSAGE` in 448761) to the system message
//! table. A type whose table entry is `void 0`, or that is missing from it, draws nothing at all, and a handler
//! that returns `null` draws nothing either. Types in `USER_MESSAGE` use the ordinary message layout. Type 21 is
//! the thread starter: the message it references is drawn in its place.

use crate::{Id, Message, User, id, text};
use chrono::{DateTime, Utc};
use serde_json::Value;
use std::sync::{Arc, LazyLock};

pub const DEFAULT: u64 = 0;
pub const RECIPIENT_ADD: u64 = 1;
pub const RECIPIENT_REMOVE: u64 = 2;
pub const CALL: u64 = 3;
pub const CHANNEL_NAME_CHANGE: u64 = 4;
pub const CHANNEL_ICON_CHANGE: u64 = 5;
pub const CHANNEL_PINNED_MESSAGE: u64 = 6;
pub const USER_JOIN: u64 = 7;
pub const GUILD_BOOST: u64 = 8;
pub const GUILD_BOOST_TIER_1: u64 = 9;
pub const GUILD_BOOST_TIER_2: u64 = 10;
pub const GUILD_BOOST_TIER_3: u64 = 11;
pub const CHANNEL_FOLLOW_ADD: u64 = 12;
pub const GUILD_STREAM: u64 = 13;
pub const GUILD_DISCOVERY_DISQUALIFIED: u64 = 14;
pub const GUILD_DISCOVERY_REQUALIFIED: u64 = 15;
pub const GUILD_DISCOVERY_GRACE_PERIOD_INITIAL_WARNING: u64 = 16;
pub const GUILD_DISCOVERY_GRACE_PERIOD_FINAL_WARNING: u64 = 17;
pub const THREAD_CREATED: u64 = 18;
pub const REPLY: u64 = 19;
pub const CHAT_INPUT_COMMAND: u64 = 20;
pub const THREAD_STARTER_MESSAGE: u64 = 21;
pub const GUILD_INVITE_REMINDER: u64 = 22;
pub const CONTEXT_MENU_COMMAND: u64 = 23;
pub const AUTO_MODERATION_ACTION: u64 = 24;
pub const ROLE_SUBSCRIPTION_PURCHASE: u64 = 25;
pub const INTERACTION_PREMIUM_UPSELL: u64 = 26;
pub const STAGE_START: u64 = 27;
pub const STAGE_END: u64 = 28;
pub const STAGE_SPEAKER: u64 = 29;
pub const STAGE_RAISE_HAND: u64 = 30;
pub const STAGE_TOPIC: u64 = 31;
pub const GUILD_APPLICATION_PREMIUM_SUBSCRIPTION: u64 = 32;
pub const PRIVATE_CHANNEL_INTEGRATION_ADDED: u64 = 33;
pub const PRIVATE_CHANNEL_INTEGRATION_REMOVED: u64 = 34;
pub const PREMIUM_REFERRAL: u64 = 35;
pub const GUILD_INCIDENT_ALERT_MODE_ENABLED: u64 = 36;
pub const GUILD_INCIDENT_ALERT_MODE_DISABLED: u64 = 37;
pub const GUILD_INCIDENT_REPORT_RAID: u64 = 38;
pub const GUILD_INCIDENT_REPORT_FALSE_ALARM: u64 = 39;
pub const GUILD_DEADCHAT_REVIVE_PROMPT: u64 = 40;
pub const CUSTOM_GIFT: u64 = 41;
pub const GUILD_GAMING_STATS_PROMPT: u64 = 42;
pub const PURCHASE_NOTIFICATION: u64 = 44;
pub const VOICE_HANGOUT_INVITE: u64 = 45;
pub const POLL_RESULT: u64 = 46;
pub const CHANGELOG: u64 = 47;
pub const NITRO_NOTIFICATION: u64 = 48;
pub const CHANNEL_LINKED_TO_LOBBY: u64 = 49;
pub const GIFTING_PROMPT: u64 = 50;
pub const IN_GAME_MESSAGE_NUX: u64 = 51;
pub const GUILD_JOIN_REQUEST_ACCEPT_NOTIFICATION: u64 = 52;
pub const GUILD_JOIN_REQUEST_REJECT_NOTIFICATION: u64 = 53;
pub const GUILD_JOIN_REQUEST_WITHDRAWN_NOTIFICATION: u64 = 54;
pub const HD_STREAMING_UPGRADED: u64 = 55;
pub const CHAT_WALLPAPER_SET: u64 = 56;
pub const CHAT_WALLPAPER_REMOVED: u64 = 57;
pub const REPORT_TO_MOD_DELETED_MESSAGE: u64 = 58;
pub const REPORT_TO_MOD_TIMEOUT_USER: u64 = 59;
pub const REPORT_TO_MOD_KICK_USER: u64 = 60;
pub const REPORT_TO_MOD_BAN_USER: u64 = 61;
pub const REPORT_TO_MOD_CLOSED_REPORT: u64 = 62;
pub const EMOJI_ADDED: u64 = 63;
pub const PREMIUM_GROUP_INVITE: u64 = 64;
pub const VOICE_SESSION: u64 = 65;
pub const FRIEND_REQUEST_ACCEPTED: u64 = 67;
pub const MEDIA_MENTION_MESSAGE: u64 = 68;
pub const GUILD_SPACE_MESSAGE: u64 = 69;

/// `USER_MESSAGE` in module 448761: the types drawn with the ordinary message layout.
pub const USER_MESSAGE: [u64; 9] = [
    DEFAULT,
    REPLY,
    CHAT_INPUT_COMMAND,
    CONTEXT_MENU_COMMAND,
    INTERACTION_PREMIUM_UPSELL,
    CUSTOM_GIFT,
    VOICE_HANGOUT_INVITE,
    CHANGELOG,
    MEDIA_MENTION_MESSAGE,
];

/// Module 143413: a message is a system message when its type is not a user message.
pub fn is_system(kind: u64) -> bool {
    !USER_MESSAGE.contains(&kind)
}

/// What a message turns into on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presentation {
    /// The ordinary layout: author, time, content, files, embeds.
    Normal,
    /// THREAD_STARTER_MESSAGE: the referenced message in the ordinary layout, or the "could not load" line.
    ThreadStarter,
    /// One line with an icon in the gutter.
    System,
    /// Nothing is drawn: the official table has no entry, or its entry returns `null`.
    Nothing,
}

/// Module 117096 routes type 24 to either an action on a user's message
/// (n4) or a safety notification (iC). Neither requires top-level text.
/// Only accept the structured embeds on the actual system message type.
pub fn automod_embed(message: &Message) -> Option<&crate::Embed> {
    if message.kind != AUTO_MODERATION_ACTION {
        return None;
    }
    message.embeds.iter().find(|embed| {
        matches!(
            embed.kind.as_str(),
            "auto_moderation_message" | "auto_moderation_notification"
        )
    })
}

/// The system table's entry for a type: whether it draws anything for this message.
pub fn presentation(message: &Message) -> Presentation {
    let kind = message.kind;
    if USER_MESSAGE.contains(&kind) {
        return Presentation::Normal;
    }
    match kind {
        THREAD_STARTER_MESSAGE => Presentation::ThreadStarter,
        // Table entries that are `void 0`, and types the table does not list.
        GUILD_INVITE_REMINDER
        | GUILD_DEADCHAT_REVIVE_PROMPT
        | GUILD_GAMING_STATS_PROMPT
        | HD_STREAMING_UPGRADED
        | CHAT_WALLPAPER_SET
        | CHAT_WALLPAPER_REMOVED
        | EMOJI_ADDED => Presentation::Nothing,
        // `tG` draws the report-to-mod notices only for the moderators who can see them; the app has no such view.
        REPORT_TO_MOD_DELETED_MESSAGE
        | REPORT_TO_MOD_TIMEOUT_USER
        | REPORT_TO_MOD_KICK_USER
        | REPORT_TO_MOD_BAN_USER
        | REPORT_TO_MOD_CLOSED_REPORT => Presentation::Nothing,
        AUTO_MODERATION_ACTION if automod_embed(message).is_some() => Presentation::Normal,
        AUTO_MODERATION_ACTION => Presentation::Nothing,
        // `eB` needs the result fields of the first embed.
        POLL_RESULT => {
            if message.embeds.first().is_some_and(|embed| {
                embed
                    .fields
                    .iter()
                    .any(|field| field.name == "poll_question_text")
            }) {
                Presentation::System
            } else {
                Presentation::Nothing
            }
        }
        // Handlers rendered directly by the app as DM promo/gift/notification cards.
        NITRO_NOTIFICATION | PREMIUM_REFERRAL | GIFTING_PROMPT | PREMIUM_GROUP_INVITE => {
            Presentation::System
        }
        RECIPIENT_ADD
        | RECIPIENT_REMOVE
        | CALL
        | CHANNEL_NAME_CHANGE
        | CHANNEL_ICON_CHANGE
        | CHANNEL_PINNED_MESSAGE
        | USER_JOIN
        | GUILD_BOOST..=GUILD_BOOST_TIER_3
        | CHANNEL_FOLLOW_ADD
        | GUILD_STREAM
        | GUILD_DISCOVERY_DISQUALIFIED..=GUILD_DISCOVERY_GRACE_PERIOD_FINAL_WARNING
        | THREAD_CREATED
        | ROLE_SUBSCRIPTION_PURCHASE
        | STAGE_START..=STAGE_TOPIC
        | GUILD_APPLICATION_PREMIUM_SUBSCRIPTION
        | PRIVATE_CHANNEL_INTEGRATION_ADDED
        | PRIVATE_CHANNEL_INTEGRATION_REMOVED
        | GUILD_INCIDENT_ALERT_MODE_ENABLED..=GUILD_INCIDENT_REPORT_FALSE_ALARM
        | PURCHASE_NOTIFICATION
        | CHANNEL_LINKED_TO_LOBBY
        | IN_GAME_MESSAGE_NUX
        | GUILD_JOIN_REQUEST_ACCEPT_NOTIFICATION..=GUILD_JOIN_REQUEST_WITHDRAWN_NOTIFICATION
        | VOICE_SESSION
        | GUILD_SPACE_MESSAGE
        | FRIEND_REQUEST_ACCEPTED => {
            // Four types have their own line in the app; the others draw when their handler has what it needs.
            let own = matches!(
                kind,
                CHANNEL_PINNED_MESSAGE | USER_JOIN | THREAD_CREATED | FRIEND_REQUEST_ACCEPTED
            );
            if own || system_line(message, &LineContext::default()).is_some() {
                Presentation::System
            } else {
                Presentation::Nothing
            }
        }
        // `unknown message type`: the table has no entry.
        _ => Presentation::Nothing,
    }
}

/// A call's participants and length (`message.call`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CallInfo {
    pub participants: Vec<Id>,
    pub ended: Option<DateTime<Utc>>,
}

/// `role_subscription_data`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoleSubscription {
    pub tier_name: String,
    pub total_months: u64,
    pub renewal: bool,
}

/// `guild_space_data`: what a Server Hub message is about (module 115115, in the order its handler looks).
#[derive(Clone, Debug, PartialEq)]
pub enum GuildSpaceData {
    /// `whiteboard_busy`.
    Whiteboard { users: Vec<Id>, connected: u64 },
    /// `leaderboard` (module 518782 `Nu`).
    Leaderboard {
        event: LeaderboardEvent,
        stat: LeaderboardStat,
        user: Id,
        previous: Option<Id>,
        value: u64,
        /// The game time in milliseconds.
        time: u64,
    },
    /// `music` (module 825476 `x`).
    Music {
        event: MusicEvent,
        track: Option<String>,
        artist: Option<String>,
        user: Option<Id>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaderboardEvent {
    Ended,
    Started,
    LeaderChanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaderboardStat {
    Hours,
    Days,
    UniqueGames,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MusicEvent {
    Song,
    Artist,
    Listener,
}

impl GuildSpaceData {
    fn from_value(value: &Value) -> Option<Self> {
        // The 64-bit values may come as strings.
        let number = |value: &Value| {
            value
                .as_f64()
                .or_else(|| value.as_str()?.parse::<f64>().ok())
                .map(|number| number.max(0.) as u64)
        };
        let board = &value["whiteboard_busy"];
        if board.is_object() {
            return Some(Self::Whiteboard {
                users: board["sampled_user_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(id)
                    .collect(),
                connected: number(&board["connected_user_count"]).unwrap_or(0),
            });
        }
        let leader = &value["leaderboard"];
        if leader.is_object() {
            let event = match leader["event"].as_u64()? {
                1 => LeaderboardEvent::Ended,
                2 => LeaderboardEvent::Started,
                3 => LeaderboardEvent::LeaderChanged,
                _ => return None,
            };
            let stat = match leader["stat"].as_u64()? {
                1 => LeaderboardStat::Hours,
                2 => LeaderboardStat::Days,
                3 => LeaderboardStat::UniqueGames,
                _ => return None,
            };
            let score = number(&leader["value"])?;
            return Some(Self::Leaderboard {
                event,
                stat,
                user: id(&leader["user_id"])?,
                previous: id(&leader["secondary_user_id"]),
                value: score,
                time: number(&leader["secondary_value"])
                    .filter(|time| *time > 0)
                    .unwrap_or(score),
            });
        }
        let music = &value["music"];
        let named = |value: &Value| text(value).filter(|name| !name.is_empty());
        Some(Self::Music {
            event: match music["event"].as_u64()? {
                1 => MusicEvent::Song,
                2 => MusicEvent::Artist,
                3 => MusicEvent::Listener,
                _ => return None,
            },
            track: named(&music["track_title"]),
            artist: named(&music["artist_name"]),
            user: id(&music["user_id"]),
        })
    }

    /// The people the line names, to be looked up (and asked for) by the caller of [`system_line`].
    pub fn users(&self) -> Vec<Id> {
        match self {
            Self::Whiteboard { users, .. } => users.clone(),
            Self::Leaderboard { user, previous, .. } => {
                std::iter::once(*user).chain(*previous).collect()
            }
            Self::Music { user, .. } => user.iter().copied().collect(),
        }
    }
}

/// Ordinary chat messages share an empty view. Snapshots of richer
/// messages keep the same fields until a poll, reply or component changes.
#[derive(Clone, Debug, Default)]
pub struct MessageExtra(Option<Arc<MessageFields>>);

static NO_FIELDS: LazyLock<MessageFields> = LazyLock::new(MessageFields::default);

impl std::ops::Deref for MessageExtra {
    type Target = MessageFields;

    fn deref(&self) -> &MessageFields {
        self.0.as_deref().unwrap_or(&NO_FIELDS)
    }
}

impl std::ops::DerefMut for MessageExtra {
    fn deref_mut(&mut self) -> &mut MessageFields {
        Arc::make_mut(self.0.get_or_insert_with(Arc::default))
    }
}

impl PartialEq for MessageExtra {
    fn eq(&self, other: &Self) -> bool {
        (self.0.is_none() && other.0.is_none()) || **self == **other
    }
}

/// The parts of a message that only some types carry.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageFields {
    /// `mentions`: the users named in the message (the target of a group add or remove).
    pub mention_users: Vec<User>,
    /// The member who added an app, resolved from the merged user store.
    pub actor_id: Option<Id>,
    pub application: Option<(Id, String)>,
    /// `application.icon`.
    pub application_icon: Option<String>,
    /// `application.content_classification.discord_classifications`.
    pub application_classification: Option<u64>,
    /// `activity_instance`: the message tells of an activity that was launched in its channel (module 271923).
    pub activity_instance: bool,
    pub call: Option<CallInfo>,
    pub purchase_product: Option<String>,
    pub role_subscription: Option<RoleSubscription>,
    /// `interaction`: the command a reply answers, as (`displayName` = `name_localized ?? name`, who ran it; module 432005).
    pub interaction: Option<(String, User)>,
    /// `interaction_metadata.command_type` when `interaction_metadata.type == 2` (`APPLICATION_COMMAND`, module 597929).
    pub interaction_command_type: Option<u64>,
    /// `interaction_data`: fetched on demand by `S7` (module 706727) or carried by a locally sending command (module
    /// 545152); allocated only once present.
    pub interaction_data: Option<Box<InteractionData>>,
    /// `interaction_metadata.ephemerality_reason`: why an app's answer reached only this account (module 376767).
    pub ephemerality_reason: Option<u64>,
    /// Who ran the command this message answers (`interaction_metadata.user`), when its app is installed to that
    /// person's account and not to the server: `authorizing_integration_owners` has `USER_INSTALL` (1) alone. That
    /// person may delete the answer (`canDeleteOwnMessage`, module 383233).
    pub own_app_user: Option<Id>,
    /// `thread`: the thread the message started, as the message carries it (the channel store keeps it).
    pub thread: Option<crate::Thread>,
    /// `poll`: the question text and the answers, as (text, votes).
    pub poll: Option<Poll>,
    /// `activity.type`: an activity invite carried by the message.
    pub activity: Option<u64>,
    /// `activity.party_id`: party identifier of an activity invite (e.g. `spotify:<host_id>`).
    pub activity_party_id: Option<String>,
    /// Whether `components` is not empty.
    pub has_components: bool,
    /// `components`: the controls and layout parts under the message (`components` module).
    pub components: Vec<super::components::Component>,
    /// `referenced_message` was sent as `null`: the message this one points at was deleted.
    pub reference_deleted: bool,
    /// `soundboard_sounds`: the sounds the message's soundmoji name, which a sent message draws them from (module
    /// 470020; the soundboard store is only asked for a message not yet sent).
    pub soundboard_sounds: Vec<MessageSound>,
    /// `gift_info`: gift soundboard effect and emoji confetti attached to a custom gift message (module 383233).
    pub gift_info: Option<MessageGiftInfo>,
    /// `guild_space_data`: what a Server Hub message is about.
    pub guild_space: Option<GuildSpaceData>,
}

/// Application command types (`kc` in module 155718).
pub const COMMAND_TYPE_CHAT: u64 = 1;
pub const COMMAND_TYPE_USER: u64 = 2;
pub const COMMAND_TYPE_MESSAGE: u64 = 3;
pub const COMMAND_TYPE_PRIMARY_ENTRY_POINT: u64 = 4;

/// Application command option types (`n4` in module 155718).
pub const OPTION_SUB_COMMAND: u64 = 1;
pub const OPTION_SUB_COMMAND_GROUP: u64 = 2;
pub const OPTION_STRING: u64 = 3;
pub const OPTION_INTEGER: u64 = 4;
pub const OPTION_BOOLEAN: u64 = 5;
pub const OPTION_USER: u64 = 6;
pub const OPTION_CHANNEL: u64 = 7;
pub const OPTION_ROLE: u64 = 8;
pub const OPTION_MENTIONABLE: u64 = 9;
pub const OPTION_NUMBER: u64 = 10;
pub const OPTION_ATTACHMENT: u64 = 11;

/// Executed command payload (`GET /channels/{channel}/messages/{message}/interaction-data`, module 706727 `S7`,
/// rendered by `Y` in module 267508).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InteractionData {
    pub id: Option<String>,
    pub name: String,
    /// `type` (`kc` in module 155718: 1 = CHAT, 2 = USER, 3 = MESSAGE, 4 = PRIMARY_ENTRY_POINT).
    pub kind: u64,
    pub options: Vec<InteractionOption>,
    pub application_command: Option<ApplicationCommandSpec>,
    /// Optional fallback names if the server payload includes a `resolved` map.
    pub resolved: Option<Box<InteractionResolved>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InteractionOption {
    pub name: String,
    /// `type` (`n4` in module 155718).
    pub kind: u64,
    pub value: Option<InteractionOptionValue>,
    pub options: Vec<InteractionOption>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InteractionOptionValue {
    String(String),
    Integer(i64),
    Number(f64),
    Bool(bool),
}

impl InteractionOptionValue {
    pub fn from_value(value: &Value) -> Option<Self> {
        if let Some(s) = value.as_str() {
            Some(Self::String(s.to_owned()))
        } else if let Some(b) = value.as_bool() {
            Some(Self::Bool(b))
        } else if let Some(i) = value.as_i64() {
            Some(Self::Integer(i))
        } else if let Some(u) = value.as_u64() {
            i64::try_from(u)
                .map(Self::Integer)
                .ok()
                .or_else(|| Some(Self::String(u.to_string())))
        } else {
            value.as_f64().map(Self::Number)
        }
    }

    /// Matches JS `===` for option choices (integers and equal floats compare equal).
    pub fn matches_choice(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Integer(a), Self::Integer(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a == b,
            (Self::Integer(a), Self::Number(b)) => (*a as f64) == *b,
            (Self::Number(a), Self::Integer(b)) => *a == (*b as f64),
            _ => false,
        }
    }

    pub fn to_display_string(&self) -> String {
        match self {
            Self::String(s) => s.clone(),
            Self::Integer(i) => i.to_string(),
            Self::Number(f) => f.to_string(),
            Self::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
        }
    }

    pub fn as_id(&self) -> Option<Id> {
        match self {
            Self::String(s) => s.parse().ok(),
            Self::Integer(i) => u64::try_from(*i).ok(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApplicationCommandSpec {
    pub id: Option<String>,
    pub name: String,
    pub name_localized: Option<String>,
    pub options: Vec<ApplicationCommandOptionSpec>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApplicationCommandOptionSpec {
    pub name: String,
    pub name_localized: Option<String>,
    pub choices: Vec<ApplicationCommandChoice>,
    pub options: Vec<ApplicationCommandOptionSpec>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ApplicationCommandChoice {
    pub name: String,
    pub name_localized: Option<String>,
    pub value: InteractionOptionValue,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InteractionResolved {
    pub users: std::collections::HashMap<Id, String>,
    pub roles: std::collections::HashMap<Id, String>,
    pub channels: std::collections::HashMap<Id, String>,
}

fn snowflake_string(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|n| n.to_string()))
}

impl InteractionOption {
    pub fn from_value(value: &Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let name = text(&value["name"])?;
        let kind = value["type"].as_u64().unwrap_or(OPTION_STRING);
        let option_value = value
            .get("value")
            .and_then(InteractionOptionValue::from_value);
        let options = value["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Self::from_value)
            .collect();
        Some(Self {
            name,
            kind,
            value: option_value,
            options,
        })
    }
}

impl ApplicationCommandChoice {
    pub fn from_value(value: &Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let name = text(&value["name"])?;
        let name_localized = text(&value["name_localized"]);
        let choice_value = value
            .get("value")
            .and_then(InteractionOptionValue::from_value)?;
        Some(Self {
            name,
            name_localized,
            value: choice_value,
        })
    }

    pub fn display_name(&self) -> &str {
        self.name_localized.as_deref().unwrap_or(&self.name)
    }
}

impl ApplicationCommandOptionSpec {
    pub fn from_value(value: &Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let name = text(&value["name"])?;
        let name_localized = text(&value["name_localized"]);
        let choices = value["choices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(ApplicationCommandChoice::from_value)
            .collect();
        let options = value["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Self::from_value)
            .collect();
        Some(Self {
            name,
            name_localized,
            choices,
            options,
        })
    }

    pub fn display_name(&self) -> &str {
        self.name_localized.as_deref().unwrap_or(&self.name)
    }
}

impl ApplicationCommandSpec {
    pub fn from_value(value: &Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let name = text(&value["name"]).unwrap_or_default();
        let name_localized = text(&value["name_localized"]);
        let options = value["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(ApplicationCommandOptionSpec::from_value)
            .collect();
        Some(Self {
            id: snowflake_string(&value["id"]),
            name,
            name_localized,
            options,
        })
    }
}

impl InteractionResolved {
    fn from_value(value: &Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let mut resolved = Self::default();
        if let Some(users) = value["users"].as_object() {
            for (key, user) in users {
                if let Ok(uid) = key.parse::<Id>()
                    && let Some(label) = text(&user["global_name"])
                        .or_else(|| text(&user["username"]))
                {
                    resolved.users.insert(uid, label);
                }
            }
        }
        if let Some(members) = value["members"].as_object() {
            for (key, member) in members {
                if let Ok(uid) = key.parse::<Id>()
                    && let Some(nick) = text(&member["nick"])
                {
                    resolved.users.insert(uid, nick);
                }
            }
        }
        if let Some(roles) = value["roles"].as_object() {
            for (key, role) in roles {
                if let Ok(rid) = key.parse::<Id>()
                    && let Some(name) = text(&role["name"])
                {
                    resolved.roles.insert(rid, name);
                }
            }
        }
        if let Some(channels) = value["channels"].as_object() {
            for (key, channel) in channels {
                if let Ok(cid) = key.parse::<Id>()
                    && let Some(name) = text(&channel["name"])
                {
                    resolved.channels.insert(cid, name);
                }
            }
        }
        (!resolved.users.is_empty()
            || !resolved.roles.is_empty()
            || !resolved.channels.is_empty())
        .then_some(resolved)
    }
}

impl InteractionData {
    pub fn from_value(value: &Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let application_command = value
            .get("application_command")
            .and_then(ApplicationCommandSpec::from_value);
        let name = text(&value["name"]).or_else(|| {
            application_command
                .as_ref()
                .map(|cmd| cmd.name.clone())
                .filter(|name| !name.is_empty())
        })?;
        let kind = value["type"].as_u64().unwrap_or(COMMAND_TYPE_CHAT);
        let options = value["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(InteractionOption::from_value)
            .collect();
        let resolved = value
            .get("resolved")
            .and_then(InteractionResolved::from_value)
            .map(Box::new);
        Some(Self {
            id: snowflake_string(&value["id"]),
            name,
            kind,
            options,
            application_command,
            resolved,
        })
    }

    /// `c.application_command?.name_localized ?? c.name` (module 267508 `Y`).
    pub fn display_name(&self) -> &str {
        self.application_command
            .as_ref()
            .and_then(|cmd| cmd.name_localized.as_deref())
            .unwrap_or(&self.name)
    }

    /// Whether `Y` in module 267508 still fetches `/interaction-data` (`c.type === CHAT && undefined === c.application_command`).
    pub fn needs_application_command(&self) -> bool {
        self.kind == COMMAND_TYPE_CHAT && self.application_command.is_none()
    }
}

/// Gift sound effect and emoji confetti metadata (`message.gift_info`, module 383233).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageGiftInfo {
    pub sound_id: Option<String>,
    pub emoji_id: Option<String>,
    pub emoji_name: Option<String>,
}

impl MessageGiftInfo {
    pub fn from_value(value: &Value) -> Option<Self> {
        if !value.is_object() {
            return None;
        }
        let string = |v: &Value| {
            v.as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        };
        let sound_id = string(&value["sound_effect"]["id"])
            .or_else(|| string(&value["sound_effect"]["sound_id"]));
        let emoji_id = string(&value["emoji_confetti"]["id"]);
        let emoji_name = value["emoji_confetti"]["name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if sound_id.is_none() && emoji_id.is_none() && emoji_name.is_none() {
            return None;
        }
        Some(Self {
            sound_id,
            emoji_id,
            emoji_name,
        })
    }
}

/// A sound a message carries for its soundmoji (`soundboard_sounds[]`, made a sound record by `N0` of module 807348:
/// `guild_id` is "0" for a default sound, `available` is true unless it says otherwise).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MessageSound {
    pub sound_id: String,
    pub guild_id: String,
    pub name: String,
    pub volume: f64,
    pub emoji_id: Option<String>,
    pub emoji_name: Option<String>,
    pub available: bool,
}

impl MessageSound {
    fn from_value(value: &Value) -> Option<Self> {
        let string = |value: &Value| {
            value
                .as_str()
                .map(str::to_owned)
                .or_else(|| value.as_u64().map(|number| number.to_string()))
        };
        Some(Self {
            sound_id: string(&value["sound_id"])?,
            guild_id: string(&value["guild_id"]).unwrap_or_else(|| "0".to_owned()),
            name: text(&value["name"]).unwrap_or_default(),
            volume: value["volume"].as_f64().unwrap_or(1.),
            emoji_id: string(&value["emoji_id"]),
            emoji_name: text(&value["emoji_name"]),
            available: value["available"].as_bool().unwrap_or(true),
        })
    }

    /// Every sound of a `soundboard_sounds` list.
    pub fn list(value: &Value) -> Vec<Self> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Self::from_value)
            .collect()
    }
}

/// `poll`: what a poll message shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Poll {
    pub question: String,
    pub answers: Vec<String>,
    pub expiry: Option<DateTime<Utc>>,
    pub multiselect: bool,
    pub finalized: bool,
    /// Votes per answer, when the results are already in.
    pub counts: Vec<u64>,
    /// `answers[].answer_id`, in the order of `answers`.
    pub answer_ids: Vec<u64>,
    /// `answers[].poll_media.emoji`.
    pub emoji: Vec<Option<PollEmoji>>,
    /// `answers[].poll_media.attachment_ids`: the pictures of an image-only answer.
    pub attachments: Vec<Vec<Id>>,
    /// `results.answer_counts[].me_voted`: whether this account picked the answer.
    pub me_voted: Vec<bool>,
    /// `layout_type`: 1 default, 2 image-only answers (module 744593).
    pub layout: u64,
    /// The people known to have picked each answer, by answer id: what a vote event or a loaded voters list told
    /// this session (the VOTE reactions of `ReactionStore`, which the vote-count tooltip reads).
    pub voters: std::collections::HashMap<u64, Vec<Id>>,
}

/// `poll_media.emoji`: a custom emoji by id, or a unicode one by its characters.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PollEmoji {
    pub id: Option<Id>,
    pub name: String,
    pub animated: bool,
}

impl MessageExtra {
    /// For the memory report. A snapshot can share this storage.
    pub fn allocated_fields(&self) -> Option<&MessageFields> {
        self.0.as_deref()
    }

    pub fn from_value(value: &Value) -> Self {
        let parse_time = |time: &Value| {
            time.as_str()
                .and_then(|time| DateTime::parse_from_rfc3339(time).ok())
                .map(|time| time.with_timezone(&Utc))
        };
        let fields = MessageFields {
            actor_id: id(&value["actor"]["id"]),
            mention_users: value["mentions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(User::from_value)
                .collect(),
            application: application(&value["application"]),
            application_icon: text(&value["application"]["icon"]),
            application_classification: classification(&value["application"]),
            activity_instance: value["activity_instance"].is_object(),
            call: value["call"].is_object().then(|| CallInfo {
                participants: value["call"]["participants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(id)
                    .collect(),
                ended: parse_time(&value["call"]["ended_timestamp"]),
            }),
            purchase_product: text(
                &value["purchase_notification"]["guild_product_purchase"]["product_name"],
            ),
            role_subscription: value["role_subscription_data"].is_object().then(|| {
                RoleSubscription {
                    tier_name: text(&value["role_subscription_data"]["tier_name"])
                        .unwrap_or_default(),
                    total_months: value["role_subscription_data"]["total_months_subscribed"]
                        .as_u64()
                        .unwrap_or(0),
                    renewal: value["role_subscription_data"]["is_renewal"]
                        .as_bool()
                        .unwrap_or(false),
                }
            }),
            interaction: text(&value["interaction"]["name_localized"])
                .or_else(|| text(&value["interaction"]["name"]))
                .zip(User::from_value(&value["interaction"]["user"])),
            interaction_command_type: (value["interaction_metadata"]["type"].as_u64() == Some(2))
                .then(|| value["interaction_metadata"]["command_type"].as_u64())
                .flatten(),
            interaction_data: value
                .get("interaction_data")
                .and_then(InteractionData::from_value)
                .map(Box::new),
            ephemerality_reason: value["interaction_metadata"]["ephemerality_reason"].as_u64(),
            own_app_user: value["interaction_metadata"]["authorizing_integration_owners"]
                .as_object()
                .filter(|owners| owners.len() == 1 && owners.contains_key("1"))
                .and_then(|_| id(&value["interaction_metadata"]["user"]["id"])),
            thread: crate::Thread::from_value(&value["thread"]),
            poll: value["poll"]
                .is_object()
                .then(|| Poll::from_value(&value["poll"])),
            activity: value["activity"]["type"].as_u64(),
            activity_party_id: text(&value["activity"]["party_id"]),
            reference_deleted: value.get("referenced_message").is_some_and(Value::is_null),
            has_components: value["components"]
                .as_array()
                .is_some_and(|components| !components.is_empty()),
            components: super::components::parse(&value["components"]),
            soundboard_sounds: MessageSound::list(&value["soundboard_sounds"]),
            gift_info: MessageGiftInfo::from_value(&value["gift_info"]),
            guild_space: GuildSpaceData::from_value(&value["guild_space_data"]),
        };
        Self((fields != *NO_FIELDS).then(|| Arc::new(fields)))
    }

    /// What `R` of module 432005 takes over from a MESSAGE_UPDATE: the application and the activity when the update has
    /// them. An update of an edited message is a whole message, so the launched activity it names counts too; one that
    /// says nothing of it leaves it as it was.
    pub(crate) fn update_activity(&mut self, update: &Value) {
        if update["application"].is_object() {
            self.application = application(&update["application"]);
            self.application_icon = text(&update["application"]["icon"]);
            self.application_classification = classification(&update["application"]);
        }
        if update["activity"].is_object() {
            self.activity = update["activity"]["type"].as_u64();
            self.activity_party_id = text(&update["activity"]["party_id"]);
        }
        if update["activity_instance"].is_object() {
            self.activity_instance = true;
        }
    }
}

fn application(value: &Value) -> Option<(Id, String)> {
    id(&value["id"]).zip(text(&value["name"]))
}

fn classification(application: &Value) -> Option<u64> {
    application["content_classification"]["discord_classifications"].as_u64()
}

/// The icon in front of a system line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineIcon {
    /// `PencilIcon` xs.
    Pencil,
    /// `PinIcon` sm.
    Pin,
    /// `ThreadIcon`.
    Thread,
    /// The green arrow image (module 617184): somebody came in.
    ArrowIn,
    /// The red arrow image (module 884797): somebody went out.
    ArrowOut,
    /// `StageIcon` md, green when a stage starts.
    StageStart,
    Stage,
    /// `HandRequestSpeakIcon`.
    Hand,
    /// `MicrophoneArrowRightIcon`.
    SpeakerArrow,
    /// `TicketIcon`.
    Ticket,
    /// `RefreshIcon` sm in the positive colour.
    Refresh,
    /// `VoiceNormalIcon` md in the positive colour.
    Voice,
    /// Module 175476: a call that was joined.
    Call,
    /// Module 130158: a call that was missed.
    CallMissed,
    /// Module 290388: a warning for discovery.
    Warning,
    /// Module 222548.
    Discovery,
    /// The server boost icon of `sY`: the boost badge.
    Boost,
    /// `GameControllerIcon` sm.
    GameController,
    /// `PollsIcon` xs.
    Polls,
    /// `TrophyIcon` sm.
    Trophy,
    /// `MusicIcon` xs.
    Music,
    /// `PaintbrushThinIcon` xs.
    Paintbrush,
}

/// A piece of a system line.
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
    /// A user's name: a link to their profile.
    User(Box<User>),
    /// A name with no profile behind it (an application, a webhook).
    Name(String),
    /// Medium weight, strong colour.
    Bold(String),
    /// `Anchor`: a link in the content colour.
    Link(String),
    /// The trophy after the winner's name in a finished leaderboard week (module 125858, 16px).
    Winner,
}

/// The trailing control of a line, drawn by the view: `T.A.Action` "Join the call" (`oa9mvZ`) after an active call's
/// line, or the "Edit Group" link (`5Q9+/L`, the `editGroupButton` of the group name and icon lines).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineAction {
    JoinCall,
    EditGroup,
    /// The Server Hub, with the link's text.
    ServerHub(&'static str),
}

/// A system message's line.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub icon: LineIcon,
    pub parts: Vec<Part>,
    pub action: Option<LineAction>,
}

/// What the line needs to know about where the message sits.
#[derive(Clone, Debug, Default)]
pub struct LineContext {
    pub guild_name: Option<String>,
    pub in_thread: bool,
    pub in_group_dm: bool,
    pub in_forum_post: bool,
    pub me: Id,
    /// The people a Server Hub message names, as far as they are known ([`GuildSpaceData::users`]).
    pub hub_users: Vec<User>,
}

/// `moment.duration(...).humanize()` in the interface locale.
pub fn humanize(milliseconds: i64) -> String {
    dc_intl::humanize(milliseconds, false)
}

/// What a hook of a message stands for in the line.
#[derive(Clone, Copy)]
enum Hook<'a> {
    /// A user's name, a link to their profile (`usernameHook` and the like).
    User(&'a User),
    /// A name with no profile behind it.
    Name,
    /// Medium weight, strong colour.
    Bold,
    /// A link.
    Link,
}

/// A catalog message as the parts of a line: its plain runs as text, `$b` as bold, `$link` as a link, and each hook
/// as `hooks` says. The hooks are given no value, so their runs carry their children (the name they wrap).
fn keyed(key: &str, values: &[(&str, dc_intl::Arg<'_>)], hooks: &[(&str, Hook<'_>)]) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    for (text, tag) in dc_intl::format_runs(key, values) {
        let hook = tag.as_deref().and_then(|tag| {
            hooks
                .iter()
                .find(|(name, _)| *name == tag)
                .map(|(_, hook)| *hook)
        });
        let part = match (tag.as_deref(), hook) {
            (_, Some(Hook::User(user))) => Part::User(Box::new(user.clone())),
            (_, Some(Hook::Name)) => Part::Name(text),
            (Some("$b"), None) | (_, Some(Hook::Bold)) => Part::Bold(text),
            (Some("$link"), None) | (_, Some(Hook::Link)) => Part::Link(text),
            _ => Part::Text(text),
        };
        parts.push(part);
    }
    parts
}

/// The last text of a line without its trailing space, for a line the view ends with a control of its own.
fn trim_end(mut parts: Vec<Part>) -> Vec<Part> {
    if let Some(Part::Text(text)) = parts.last_mut() {
        let kept = text.trim_end().len();
        text.truncate(kept);
        if text.is_empty() {
            parts.pop();
        }
    }
    parts
}

/// The three Server Hub lines of module 115115 (`eb`, `ej`, `eR`).
fn hub_line(data: &GuildSpaceData, users: &[User]) -> Line {
    let known = |id: Option<Id>| id.and_then(|id| users.iter().find(|user| user.id == id));
    // Somebody not loaded yet has the catalog's word for an unknown user.
    let name = |user: Option<&User>| {
        user.map_or_else(
            || dc_intl::t("sKdZ6U").to_owned(),
            |user| user.display_name().to_owned(),
        )
    };
    fn hook(user: Option<&User>) -> Hook<'_> {
        user.map_or(Hook::Name, Hook::User)
    }
    match data {
        GuildSpaceData::Whiteboard {
            users: sampled,
            connected,
        } => {
            let shown: Vec<&User> = sampled
                .iter()
                .filter_map(|id| known(Some(*id)))
                .take(2)
                .collect();
            let more = connected.saturating_sub(shown.len() as u64);
            let parts = match shown.first() {
                Some(first) if more > 0 => {
                    let second = shown.get(1).copied();
                    keyed(
                        "fcmI49",
                        &[
                            ("displayCount", (shown.len() as u64).into()),
                            ("username", first.display_name().into()),
                            ("username2", name(second).into()),
                            ("additionalCount", more.into()),
                        ],
                        &[
                            ("usernameHook", Hook::User(first)),
                            ("username2Hook", hook(second)),
                        ],
                    )
                }
                _ => vec![Part::Text(dc_intl::t("Sxxqdx").to_owned())],
            };
            Line {
                icon: LineIcon::Paintbrush,
                parts,
                action: Some(LineAction::ServerHub(dc_intl::t("RzWDqY"))),
            }
        }
        GuildSpaceData::Leaderboard {
            event,
            stat,
            user,
            previous,
            value,
            time,
        } => {
            use LeaderboardEvent as Event;
            use LeaderboardStat as Stat;
            // Module 523154 `Sx`.
            let key = match (event, stat) {
                (Event::Ended, Stat::Hours) => "unVTUQ",
                (Event::Ended, Stat::Days) => "/JyaTi",
                (Event::Ended, Stat::UniqueGames) => "5D7LjH",
                (Event::Started, Stat::Hours) => "ptD18B",
                (Event::Started, Stat::Days) => "2IbyWO",
                (Event::Started, Stat::UniqueGames) => "Y6K3qc",
                (Event::LeaderChanged, Stat::Hours) => "8MO3bp",
                (Event::LeaderChanged, Stat::Days) => "+aHNgn",
                (Event::LeaderChanged, Stat::UniqueGames) => "CHYFwK",
            };
            let minutes = time / 60_000;
            let game_time = match minutes / 60 {
                0 => dc_intl::format("5AjG8l", &[("minutes", minutes.into())]),
                hours => dc_intl::format(
                    "Sa+h68",
                    &[("hours", hours.into()), ("minutes", (minutes % 60).into())],
                ),
            };
            let leader = known(Some(*user));
            let before = known(*previous);
            let mut parts = keyed(
                key,
                &[
                    ("username", name(leader).into()),
                    ("previousUsername", name(before).into()),
                    ("value", (*value).into()),
                    ("gameTime", game_time.into()),
                ],
                &[
                    ("usernameHook", hook(leader)),
                    ("previousUsernameHook", hook(before)),
                ],
            );
            if *event == Event::Ended
                && let Some(at) = parts
                    .iter()
                    .position(|part| matches!(part, Part::User(_) | Part::Name(_)))
            {
                parts.insert(at + 1, Part::Winner);
            }
            Line {
                icon: LineIcon::Trophy,
                parts,
                action: Some(LineAction::ServerHub(dc_intl::t("O1h3uU"))),
            }
        }
        GuildSpaceData::Music {
            event,
            track,
            artist,
            user,
        } => {
            let listener = known(*user);
            // Module 72216 `O`: without the name the line says only what changed.
            let parts = match event {
                MusicEvent::Song => match track {
                    Some(track) => keyed("vqPR3w", &[("trackTitle", track.into())], &[]),
                    None => vec![Part::Text(dc_intl::t("Cf11AE").to_owned())],
                },
                MusicEvent::Artist => match artist {
                    Some(artist) => keyed("ZbrKrk", &[("artistName", artist.into())], &[]),
                    None => vec![Part::Text(dc_intl::t("ygm9YB").to_owned())],
                },
                MusicEvent::Listener => match listener {
                    Some(user) => keyed(
                        "k41/aX",
                        &[("username", user.display_name().into())],
                        &[("usernameHook", Hook::User(user))],
                    ),
                    None => vec![Part::Text(dc_intl::t("OlxQF3").to_owned())],
                },
            };
            Line {
                icon: LineIcon::Music,
                parts,
                action: Some(LineAction::ServerHub(dc_intl::t("RzWDqY"))),
            }
        }
    }
}

/// The strings table's entry for a type, with the message's own data filled in. `None` when the official handler
/// would return `null` for this message.
pub fn system_line(message: &Message, context: &LineContext) -> Option<Line> {
    use dc_intl::Arg;
    let author = &message.author;
    let name = author.display_name().to_owned();
    let line = |icon, parts: Vec<Part>| Line {
        icon,
        parts,
        action: None,
    };
    // `{username}` and its `usernameHook`: the author, the shape most entries take.
    let by_author = |key: &str, extra: Vec<(&str, Arg<'_>)>, hooks: &[(&str, Hook<'_>)]| {
        let mut values = vec![("username", Arg::from(name.clone()))];
        values.extend(extra);
        let mut all = vec![("usernameHook", Hook::User(author))];
        all.extend_from_slice(hooks);
        keyed(key, &values, &all)
    };
    let guild = context.guild_name.clone().unwrap_or_default();
    let first = message.extra.mention_users.first();
    Some(match message.kind {
        RECIPIENT_ADD => {
            let target = first?;
            let parts = if context.in_thread {
                // `ss`
                keyed(
                    "tusv2h",
                    &[
                        ("actorName", Arg::from(name.clone())),
                        ("targetName", Arg::from(target.display_name())),
                    ],
                    &[
                        ("actorHook", Hook::User(author)),
                        ("targetHook", Hook::User(target)),
                    ],
                )
            } else {
                // `i1`
                by_author(
                    "MMN2Jq",
                    vec![("otherUsername", Arg::from(target.display_name()))],
                    &[("otherUsernameHook", Hook::User(target))],
                )
            };
            line(LineIcon::ArrowIn, parts)
        }
        RECIPIENT_REMOVE => {
            let target = first?;
            let left = target.id == author.id;
            let parts = match (context.in_thread, left) {
                // `sl`
                (true, _) => keyed(
                    "32QI5/",
                    &[
                        ("actorName", Arg::from(name.clone())),
                        ("targetName", Arg::from(target.display_name())),
                    ],
                    &[
                        ("actorHook", Hook::User(author)),
                        ("targetHook", Hook::User(target)),
                    ],
                ),
                // `i2` without another user.
                (false, true) => by_author("5v2xa8", Vec::new(), &[]),
                (false, false) => by_author(
                    "L2FyVq",
                    vec![("otherUsername", Arg::from(target.display_name()))],
                    &[("otherUsernameHook", Hook::User(target))],
                ),
            };
            line(LineIcon::ArrowOut, parts)
        }
        CALL => {
            let call = message.extra.call.as_ref()?;
            // Module 117096: missed is `!isCallActive && !participants.includes(me)`; a call with no end is active.
            let missed = call.ended.is_some() && !call.participants.contains(&context.me);
            // Module 480012: `call.duration.humanize()`, none while the call goes on.
            let length = call
                .ended
                .map(|ended| humanize((ended - message.timestamp).num_milliseconds()));
            let duration = |length: &String| vec![("callDuration", Arg::from(length.clone()))];
            if missed {
                let parts = match &length {
                    Some(length) => by_author("AcqBmO", duration(length), &[]),
                    None => by_author("43phHx", Vec::new(), &[]),
                };
                line(LineIcon::CallMissed, parts)
            } else {
                let parts = match &length {
                    Some(length) => by_author("7TeC1P", duration(length), &[]),
                    None => by_author("LuB5RD", Vec::new(), &[]),
                };
                let mut shown = line(LineIcon::Call, parts);
                if call.ended.is_none() {
                    shown.action = Some(LineAction::JoinCall);
                }
                shown
            }
        }
        CHANNEL_NAME_CHANGE => {
            // `iD`
            if context.in_group_dm {
                let key = if message.content.is_empty() {
                    "AI1ZZr"
                } else {
                    "geP3rU"
                };
                let parts = by_author(
                    key,
                    vec![
                        ("channelName", Arg::from(message.content.clone())),
                        ("editGroupButton", Arg::from("")),
                    ],
                    &[],
                );
                Line {
                    icon: LineIcon::Pencil,
                    parts: trim_end(parts),
                    action: Some(LineAction::EditGroup),
                }
            } else {
                let key = if context.in_forum_post {
                    "SOQ4hJ"
                } else {
                    "oItgEw"
                };
                line(
                    LineIcon::Pencil,
                    by_author(
                        key,
                        vec![("channelName", Arg::from(message.content.clone()))],
                        &[],
                    ),
                )
            }
        }
        CHANNEL_ICON_CHANGE => {
            // `iy`
            let parts = by_author("4wLp25", vec![("editGroupButton", Arg::from(""))], &[]);
            Line {
                icon: LineIcon::Pencil,
                parts: trim_end(parts),
                action: Some(LineAction::EditGroup),
            }
        }
        GUILD_BOOST..=GUILD_BOOST_TIER_3 => {
            // `sY`; the tier names of module 473145 `gb`.
            let tier = match message.kind {
                GUILD_BOOST_TIER_1 => Some("nzXtaS"),
                GUILD_BOOST_TIER_2 => Some("h33/uW"),
                GUILD_BOOST_TIER_3 => Some("BfF6ED"),
                _ => None,
            };
            // `sp`: the content is the number of boosts, 1 when it is not a positive number.
            let count = message
                .content
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|count| *count != 0.0 && !count.is_nan())
                .unwrap_or(1.0);
            let times = vec![("numSubscriptions", Arg::Num(count))];
            let parts = match tier.filter(|_| !guild.is_empty()) {
                Some(tier) => {
                    let mut values = vec![
                        ("guildName", Arg::from(guild.clone())),
                        ("newTierName", Arg::from(dc_intl::t(tier))),
                    ];
                    if count > 1.0 {
                        values.extend(times);
                        by_author("PO9uJD", values, &[])
                    } else {
                        by_author("cUfTTE", values, &[])
                    }
                }
                None if count > 1.0 => by_author("yfC9ds", times, &[]),
                None => by_author("57St/7", Vec::new(), &[]),
            };
            line(LineIcon::Boost, parts)
        }
        CHANNEL_FOLLOW_ADD => {
            // `iS`: the webhook's name is the content.
            line(
                LineIcon::ArrowIn,
                by_author(
                    "47CZc2",
                    vec![("webhookName", Arg::from(message.content.clone()))],
                    &[("webhookNameHook", Hook::Bold)],
                ),
            )
        }
        // `iB`, `iJ`, `iz`: the guild's name, else "this server" (`iV`).
        GUILD_DISCOVERY_DISQUALIFIED
        | GUILD_DISCOVERY_GRACE_PERIOD_INITIAL_WARNING
        | GUILD_DISCOVERY_GRACE_PERIOD_FINAL_WARNING => {
            let key = match message.kind {
                GUILD_DISCOVERY_DISQUALIFIED => "bYdG3f",
                GUILD_DISCOVERY_GRACE_PERIOD_INITIAL_WARNING => "vzfXql",
                _ => "/TfvyR",
            };
            let shown = if guild.is_empty() {
                dc_intl::t("wBceYP").to_owned()
            } else {
                guild.clone()
            };
            line(
                LineIcon::Warning,
                keyed(key, &[("guildName", Arg::from(shown))], &[]),
            )
        }
        GUILD_DISCOVERY_REQUALIFIED => line(
            LineIcon::Discovery,
            vec![Part::Text(dc_intl::t("tu6tOR").to_owned())],
        ),
        // `i4`, `i6`, `se`: the content is the topic.
        STAGE_START | STAGE_END | STAGE_TOPIC => {
            let (key, icon) = match message.kind {
                STAGE_START => ("Rv+TSM", LineIcon::StageStart),
                STAGE_END => ("zla/ux", LineIcon::Stage),
                _ => ("Yy6vLs", LineIcon::Stage),
            };
            line(
                icon,
                by_author(
                    key,
                    vec![("topic", Arg::from(message.content.clone()))],
                    &[],
                ),
            )
        }
        // `i8`
        STAGE_SPEAKER => line(LineIcon::SpeakerArrow, by_author("dKW5C+", Vec::new(), &[])),
        // `i9`
        STAGE_RAISE_HAND => line(LineIcon::Hand, by_author("tv2DNy", Vec::new(), &[])),
        GUILD_APPLICATION_PREMIUM_SUBSCRIPTION => {
            let parts = match &message.extra.application {
                Some((_, application)) => by_author(
                    "dXdgno",
                    vec![("applicationName", Arg::from(application.clone()))],
                    &[],
                ),
                None => by_author("O829Uu", Vec::new(), &[]),
            };
            line(LineIcon::Ticket, parts)
        }
        PRIVATE_CHANNEL_INTEGRATION_ADDED | PRIVATE_CHANNEL_INTEGRATION_REMOVED => {
            // Module 552691 `eu` / `A0`.
            let added = message.kind == PRIVATE_CHANNEL_INTEGRATION_ADDED;
            let icon = if added {
                LineIcon::ArrowIn
            } else {
                LineIcon::ArrowOut
            };
            let parts = match &message.extra.application {
                Some((_, application)) => by_author(
                    if added { "J8SaGy" } else { "eGCDak" },
                    vec![("otherUsername", Arg::from(application.clone()))],
                    &[("otherUsernameHook", Hook::Name)],
                ),
                None => by_author(if added { "+6V2sd" } else { "sAX6rs" }, Vec::new(), &[]),
            };
            line(icon, parts)
        }
        // `iw`: the content is the time the actions end, written by `toLocaleString` (not ported: the content is
        // shown as sent).
        GUILD_INCIDENT_ALERT_MODE_ENABLED => line(
            LineIcon::Warning,
            by_author(
                "+m8eD7",
                vec![("time", Arg::from(message.content.clone()))],
                &[],
            ),
        ),
        GUILD_INCIDENT_ALERT_MODE_DISABLED => {
            line(LineIcon::Warning, by_author("BHeke+", Vec::new(), &[]))
        }
        // `iK`
        GUILD_INCIDENT_REPORT_RAID => line(
            LineIcon::Warning,
            by_author("W0UBI3", vec![("guildName", Arg::from(guild.clone()))], &[]),
        ),
        // `iZ`
        GUILD_INCIDENT_REPORT_FALSE_ALARM => {
            line(LineIcon::Warning, by_author("qntXNQ", Vec::new(), &[]))
        }
        PURCHASE_NOTIFICATION => {
            let product = message.extra.purchase_product.clone()?;
            // `V`
            line(
                LineIcon::ArrowIn,
                by_author("TQs67g", vec![("productName", Arg::from(product))], &[]),
            )
        }
        CHANNEL_LINKED_TO_LOBBY => {
            let (_, application) = message.extra.application.as_ref()?;
            // `ik`
            line(
                LineIcon::Refresh,
                by_author(
                    "mAtJTC",
                    vec![("applicationName", Arg::from(application.clone()))],
                    &[("applicationNameHook", Hook::Bold)],
                ),
            )
        }
        // Without the join request's user and guild the handlers write the short strings.
        GUILD_JOIN_REQUEST_ACCEPT_NOTIFICATION => line(
            LineIcon::ArrowIn,
            vec![Part::Text(dc_intl::t("2VLV0d").to_owned())],
        ),
        GUILD_JOIN_REQUEST_REJECT_NOTIFICATION => line(
            LineIcon::ArrowOut,
            vec![Part::Text(dc_intl::t("FVF6qU").to_owned())],
        ),
        GUILD_JOIN_REQUEST_WITHDRAWN_NOTIFICATION => line(
            LineIcon::ArrowOut,
            vec![Part::Text(dc_intl::t("BMlbE7").to_owned())],
        ),
        // `s9` without the session's length.
        GUILD_SPACE_MESSAGE => hub_line(message.extra.guild_space.as_ref()?, &context.hub_users),
        VOICE_SESSION => line(
            LineIcon::Voice,
            by_author("eX6e/3", Vec::new(), &[("channelHook", Hook::Link)]),
        ),
        ROLE_SUBSCRIPTION_PURCHASE => {
            let role = message.extra.role_subscription.as_ref()?;
            // Module 942075 `gw`: with the months when there are any.
            let key = match (role.total_months > 0, role.renewal) {
                (true, true) => "Iy66M7",
                (true, false) => "eCgb2W",
                (false, true) => "mPTTdv",
                (false, false) => "mYjFFx",
            };
            line(
                LineIcon::Ticket,
                by_author(
                    key,
                    vec![
                        ("guildName", Arg::from(guild.clone())),
                        ("tierName", Arg::from(role.tier_name.clone())),
                        ("months", Arg::from(role.total_months)),
                    ],
                    &[],
                ),
            )
        }
        IN_GAME_MESSAGE_NUX => {
            let (_, application) = message.extra.application.as_ref()?;
            // `i0`
            line(
                LineIcon::GameController,
                by_author(
                    "m7Lwas",
                    vec![("gameName", Arg::from(application.clone()))],
                    &[("gameIconHook", Hook::Name)],
                ),
            )
        }
        POLL_RESULT => {
            let question = message
                .embeds
                .first()?
                .fields
                .iter()
                .find(|field| field.name == "poll_question_text")?
                .value
                .clone();
            // The title is cut to 50 characters by `EJ` (module 23339): the first 49 without trailing spaces and
            // dots, then an ellipsis.
            let title: String = if question.encode_utf16().count() > 50 {
                let kept: String = question.chars().take(49).collect();
                kept.trim_end_matches(|c: char| c.is_whitespace() || c == '.')
                    .to_owned()
                    + "…"
            } else {
                question
            };
            line(
                LineIcon::Polls,
                by_author("VJcK41", vec![("title", Arg::from(title))], &[]),
            )
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(kind: u64) -> Message {
        let mut message = Message::from_value(&serde_json::json!({
            "id": "1", "channel_id": "2", "type": kind, "content": "",
            "timestamp": "2026-11-11T10:00:00.000000+00:00",
            "author": {"id": "3", "username": "ada"},
        }))
        .unwrap();
        message.kind = kind;
        message
    }

    #[test]
    fn ordinary_messages_need_no_separate_storage_and_edits_are_local() {
        let mut plain = MessageExtra::from_value(&serde_json::json!({
            "content": "hello", "mentions": [], "components": [], "attachments": []
        }));
        assert_eq!(
            std::mem::size_of::<MessageExtra>(),
            std::mem::size_of::<usize>()
        );
        assert!(plain.allocated_fields().is_none());
        assert!(plain.poll.is_none() && !plain.has_components);
        assert!(plain.allocated_fields().is_none());
        let snapshot = plain.clone();
        plain.reference_deleted = true;
        assert!(plain.reference_deleted);
        assert!(!snapshot.reference_deleted);
        plain.reference_deleted = false;
        assert_eq!(snapshot, plain);
    }

    #[test]
    fn message_snapshots_share_read_only_details_but_keep_independent_changes() {
        let original = MessageExtra::from_value(&serde_json::json!({
            "call":{"participants":["7","8"]}, "mentions": [{"id":"8","username":"ko"}]
        }));
        let mut copy = original.clone();
        assert!(std::ptr::eq(
            original.allocated_fields().unwrap(),
            copy.allocated_fields().unwrap()
        ));
        copy.call.as_mut().unwrap().participants.pop();
        assert_eq!(original.call.as_ref().unwrap().participants, [7, 8]);
        assert_eq!(copy.call.as_ref().unwrap().participants, [7]);
        assert_eq!(copy.mention_users[0].id, 8);
        assert_ne!(original, copy);
    }

    #[test]
    fn an_app_join_retains_the_member_who_added_it() {
        let raw = serde_json::json!({"type": 7, "actor": {"id": "4242", "username": "member"}});
        assert_eq!(MessageExtra::from_value(&raw).actor_id, Some(4242));
        assert_eq!(
            MessageExtra::from_value(&serde_json::json!({"type": 7})).actor_id,
            None
        );
    }

    #[test]
    fn user_messages_use_the_ordinary_layout() {
        for kind in [0, 19, 20, 23, 26, 41, 45, 47, 68] {
            assert_eq!(presentation(&message(kind)), Presentation::Normal, "{kind}");
            assert!(!is_system(kind));
        }
    }

    #[test]
    fn the_thread_starter_is_not_an_ordinary_or_system_line() {
        assert_eq!(
            presentation(&message(THREAD_STARTER_MESSAGE)),
            Presentation::ThreadStarter
        );
    }

    #[test]
    fn premium_dm_cards_present_as_system_messages() {
        for kind in [
            NITRO_NOTIFICATION,
            PREMIUM_REFERRAL,
            GIFTING_PROMPT,
            PREMIUM_GROUP_INVITE,
        ] {
            assert_eq!(
                presentation(&message(kind)),
                Presentation::System,
                "{kind}"
            );
        }
    }

    #[test]
    fn table_entries_without_a_handler_draw_nothing() {
        for kind in [22, 40, 42, 43, 55, 56, 57, 63, 66, 70, 99] {
            assert_eq!(
                presentation(&message(kind)),
                Presentation::Nothing,
                "{kind}"
            );
        }
    }

    #[test]
    fn every_system_type_with_a_line_has_one() {
        let mut shown = message(0);
        shown.extra.mention_users = vec![User {
            id: 4,
            username: "bob".into(),
            ..User::default()
        }];
        shown.extra.application = Some((9, "Helper".into()));
        shown.extra.call = Some(CallInfo::default());
        shown.extra.purchase_product = Some("Pack".into());
        shown.extra.role_subscription = Some(RoleSubscription::default());
        shown.extra.poll = Some(Poll::default());
        for kind in 0..=70 {
            shown.kind = kind;
            if presentation(&shown) == Presentation::System
                && ![
                    CHANNEL_PINNED_MESSAGE,
                    USER_JOIN,
                    THREAD_CREATED,
                    FRIEND_REQUEST_ACCEPTED,
                    // Cards drawn directly by the app rather than via system_line.
                    NITRO_NOTIFICATION,
                    PREMIUM_REFERRAL,
                    GIFTING_PROMPT,
                    PREMIUM_GROUP_INVITE,
                ]
                .contains(&kind)
            {
                assert!(
                    system_line(&shown, &LineContext::default()).is_some(),
                    "type {kind} says System but has no line"
                );
            }
        }
    }

    #[test]
    fn server_hub_messages_say_who_leads_the_week() {
        let user = |id: Id, name: &str| User {
            id,
            username: name.into(),
            ..User::default()
        };
        let context = LineContext {
            hub_users: vec![user(7, "ada"), user(8, "bob")],
            ..LineContext::default()
        };
        let said = |data: Value, context: &LineContext| {
            let mut shown = message(GUILD_SPACE_MESSAGE);
            shown.extra = MessageExtra::from_value(&serde_json::json!({"guild_space_data": data}));
            let line = system_line(&shown, context)?;
            assert_eq!(presentation(&shown), Presentation::System);
            let words: String = line
                .parts
                .iter()
                .map(|part| match part {
                    Part::User(user) => format!("[{}]", user.username),
                    Part::Winner => " *".to_owned(),
                    Part::Text(text) | Part::Name(text) | Part::Bold(text) | Part::Link(text) => {
                        text.clone()
                    }
                })
                .collect();
            Some((line.icon, words, line.action))
        };
        let board = |event: u64, stat: u64| {
            serde_json::json!({"leaderboard": {
                "event": event, "stat": stat, "user_id": "7", "secondary_user_id": "8",
                "value": 8, "secondary_value": "63900000"
            }})
        };
        let see = Some(LineAction::ServerHub("See the leaderboard"));
        assert_eq!(
            said(board(3, 3), &context),
            Some((
                LineIcon::Trophy,
                "[ada] took 1st Place from [bob] on the leaderboard with 8 unique games and 17h 45m of game time."
                    .to_owned(),
                see
            ))
        );
        assert_eq!(
            said(board(1, 1), &context).unwrap().1,
            "[ada] * won this week\u{2019}s competition with 17h 45m of game time."
        );
        assert_eq!(
            said(board(2, 1), &LineContext::default()).unwrap().1,
            "A new leaderboard begins! Who will be this week\u{2019}s winner with the most game time? So far \
             unknown-user is in the lead."
        );
        assert_eq!(said(board(0, 1), &context), None);
        let whiteboard = |count: u64| {
            serde_json::json!({"whiteboard_busy": {
                "sampled_user_ids": ["7", "8"], "connected_user_count": count
            }})
        };
        assert_eq!(
            said(whiteboard(5), &context).unwrap().1,
            "[ada], [bob], and 3 others are using the whiteboard."
        );
        assert_eq!(
            said(whiteboard(2), &context).unwrap().1,
            "The whiteboard is active."
        );
        assert_eq!(
            said(
                serde_json::json!({"music": {"event": 3, "user_id": "8"}}),
                &context
            )
            .unwrap()
            .1,
            "[bob] is the new top listener!"
        );
        assert_eq!(
            said(serde_json::json!({"music": {"event": 1}}), &context)
                .unwrap()
                .1,
            "There\u{2019}s a new top song in Popular Music."
        );
        // Without the data the official handler draws nothing.
        let empty = message(GUILD_SPACE_MESSAGE);
        assert_eq!(presentation(&empty), Presentation::Nothing);
    }

    #[test]
    fn the_channel_name_line_follows_the_official_string() {
        let mut changed = message(CHANNEL_NAME_CHANGE);
        changed.content = "general-2".into();
        let line = system_line(&changed, &LineContext::default()).unwrap();
        assert_eq!(line.icon, LineIcon::Pencil);
        assert_eq!(
            line.parts[1..],
            [
                Part::Text(" changed the channel name: ".into()),
                Part::Bold("general-2".into())
            ]
        );
        let post = system_line(
            &changed,
            &LineContext {
                in_forum_post: true,
                ..LineContext::default()
            },
        )
        .unwrap();
        assert_eq!(
            post.parts[1],
            Part::Text(" changed the post title: ".into())
        );
    }

    #[test]
    fn boosts_name_the_tier_reached() {
        let line = system_line(
            &message(GUILD_BOOST_TIER_2),
            &LineContext {
                guild_name: Some("Fixture".into()),
                ..LineContext::default()
            },
        )
        .unwrap();
        // `cUfTTE`: "{username} just boosted the server! {guildName} has achieved **{newTierName}!**".
        assert_eq!(
            line.parts[1],
            Part::Text(" just boosted the server! Fixture has achieved ".into())
        );
        assert_eq!(line.parts[2], Part::Bold("Level 2!".into()));
        // `yfC9ds`: a content of several boosts names their number.
        let mut many = message(GUILD_BOOST);
        many.content = "3".into();
        let line = system_line(&many, &LineContext::default()).unwrap();
        assert_eq!(
            line.parts[1..],
            [
                Part::Text(" just boosted the server ".into()),
                Part::Bold("3".into()),
                Part::Text(" times!".into())
            ]
        );
    }

    /// The group name line ends before its "Edit Group" link, which the view draws as the line's action.
    #[test]
    fn the_group_name_line_leaves_its_link_to_the_view() {
        let mut renamed = message(CHANNEL_NAME_CHANGE);
        renamed.content = "pals".into();
        let line = system_line(
            &renamed,
            &LineContext {
                in_group_dm: true,
                ..LineContext::default()
            },
        )
        .unwrap();
        assert_eq!(line.action, Some(LineAction::EditGroup));
        assert_eq!(
            line.parts[1..],
            [
                Part::Text(" changed the group name: ".into()),
                Part::Bold("pals".into()),
                Part::Text(".".into())
            ]
        );
    }

    /// Module 552691 `eu`: the app's name, then the help center link.
    #[test]
    fn an_added_app_names_it_and_links_the_help_center() {
        let mut added = message(PRIVATE_CHANNEL_INTEGRATION_ADDED);
        added.extra.application = Some((5, "Helper".into()));
        let line = system_line(&added, &LineContext::default()).unwrap();
        assert_eq!(
            line.parts[1..],
            [
                Part::Text(" added the ".into()),
                Part::Name("Helper".into()),
                Part::Text(" app. See our ".into()),
                Part::Link("help center".into()),
                Part::Text(" for more info.".into())
            ]
        );
    }

    /// Module 942075: months in the plural form of the message, the membership wording without them.
    #[test]
    fn role_subscriptions_pick_their_message_by_months_and_renewal() {
        let mut joined = message(ROLE_SUBSCRIPTION_PURCHASE);
        joined.extra.role_subscription = Some(RoleSubscription {
            tier_name: "Gold".into(),
            total_months: 1,
            renewal: false,
        });
        let context = LineContext {
            guild_name: Some("Fixture".into()),
            ..LineContext::default()
        };
        let line = system_line(&joined, &context).unwrap();
        assert_eq!(line.parts.last(), Some(&Part::Text(" for 1 month!".into())));
        joined.extra.role_subscription = Some(RoleSubscription {
            tier_name: "Gold".into(),
            total_months: 0,
            renewal: true,
        });
        let line = system_line(&joined, &context).unwrap();
        assert_eq!(line.parts.last(), Some(&Part::Text(" membership!".into())));
    }

    #[test]
    fn a_missed_call_reads_from_the_viewer() {
        let mut call = message(CALL);
        call.extra.call = Some(CallInfo {
            participants: vec![3],
            ended: Some(call.timestamp + chrono::Duration::seconds(200)),
        });
        let mine = system_line(
            &call,
            &LineContext {
                me: 3,
                ..LineContext::default()
            },
        )
        .unwrap();
        assert_eq!(mine.icon, LineIcon::Call);
        assert_eq!(
            mine.parts[1],
            Part::Text(" started a call that lasted 3 minutes.".into())
        );
        let theirs = system_line(
            &call,
            &LineContext {
                me: 8,
                ..LineContext::default()
            },
        )
        .unwrap();
        assert_eq!(theirs.icon, LineIcon::CallMissed);
        assert_eq!(
            theirs.parts[0],
            Part::Text("You missed a call from ".into())
        );
    }

    #[test]
    fn humanize_matches_the_duration_rounding() {
        assert_eq!(humanize(10_000), "a few seconds");
        assert_eq!(humanize(60_000), "a minute");
        assert_eq!(humanize(200_000), "3 minutes");
        assert_eq!(humanize(3_600_000), "an hour");
        assert_eq!(humanize(3 * 3_600_000), "3 hours");
        assert_eq!(humanize(2 * 86_400_000), "2 days");
    }

    #[test]
    fn automod_keeps_user_actions_and_safety_notices_separate_from_ordinary_embeds() {
        let mut alert = message(AUTO_MODERATION_ACTION);
        assert_eq!(presentation(&alert), Presentation::Nothing);
        alert.embeds.push(crate::Embed {
            kind: "auto_moderation_notification".into(),
            ..crate::Embed::default()
        });
        assert_eq!(presentation(&alert), Presentation::Normal);
        alert.embeds[0].kind = "auto_moderation_message".into();
        alert.embeds[0].description = Some("blocked content".into());
        assert_eq!(presentation(&alert), Presentation::Normal);
        assert_eq!(
            automod_embed(&alert).unwrap().description.as_deref(),
            Some("blocked content")
        );
        alert.kind = 0;
        assert!(automod_embed(&alert).is_none());
        alert.kind = AUTO_MODERATION_ACTION;
        alert.embeds[0].kind = "rich".into();
        assert_eq!(presentation(&alert), Presentation::Nothing);
    }

    /// The lines' words come from the catalog: the line builder's string literals are catalog keys and the names of
    /// values and hooks, never interface text (the guard against a sentence written back in English).
    #[test]
    fn the_line_builder_writes_no_interface_text() {
        let source = include_str!("message_kinds.rs");
        let start = source.find("fn keyed(").expect("the builder");
        let end = source.find("#[cfg(test)]").expect("the tests");
        let body = &source[start..end];
        let allowed = ["this server", "\u{2026}", "poll_question_text"];
        let mut found = Vec::new();
        let mut rest = body;
        while let Some(open) = rest.find('"') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('"') else {
                break;
            };
            let text = &after[..close];
            rest = &after[close + 1..];
            let name = text
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '$');
            let english = dc_intl::keys_of(text).next().is_some() && !dc_intl::has_key(text);
            if !allowed.contains(&text) && (english || !(dc_intl::has_key(text) || name)) {
                found.push(text.to_owned());
            }
        }
        assert!(
            found.is_empty(),
            "literal text in the line builder: {found:?}"
        );
    }

    #[test]
    fn gift_info_parses_sound_and_confetti() {
        let with_custom = serde_json::json!({
            "gift_info": {
                "sound_effect": { "id": 12345678901234567_u64 },
                "emoji_confetti": { "id": "98765432109876543", "name": "party_blob" }
            }
        });
        let extra = MessageExtra::from_value(&with_custom);
        assert_eq!(
            extra.gift_info,
            Some(MessageGiftInfo {
                sound_id: Some("12345678901234567".to_owned()),
                emoji_id: Some("98765432109876543".to_owned()),
                emoji_name: Some("party_blob".to_owned()),
            })
        );

        let with_unicode = serde_json::json!({
            "gift_info": {
                "emoji_confetti": { "id": null, "name": "\u{1f389}" }
            }
        });
        let extra = MessageExtra::from_value(&with_unicode);
        assert_eq!(
            extra.gift_info,
            Some(MessageGiftInfo {
                sound_id: None,
                emoji_id: None,
                emoji_name: Some("\u{1f389}".to_owned()),
            })
        );

        let absent = serde_json::json!({ "gift_info": null });
        assert_eq!(MessageExtra::from_value(&absent).gift_info, None);
    }

    #[test]
    fn interaction_data_parses_nested_subcommands_choices_and_resolved() {
        let payload = serde_json::json!({
            "id": "5001",
            "name": "admin",
            "type": 1,
            "options": [{
                "type": 2,
                "name": "users",
                "options": [{
                    "type": 1,
                    "name": "ban",
                    "options": [
                        {"type": 6, "name": "target", "value": "42"},
                        {"type": 3, "name": "reason", "value": "spam"},
                        {"type": 4, "name": "days", "value": 7},
                        {"type": 5, "name": "silent", "value": true},
                        {"type": 11, "name": "proof", "value": "999"}
                    ]
                }]
            }],
            "application_command": {
                "id": "5001",
                "name": "admin",
                "name_localized": "admin-loc",
                "options": [{
                    "name": "users",
                    "name_localized": "members",
                    "options": [{
                        "name": "ban",
                        "options": [
                            {"name": "target"},
                            {
                                "name": "reason",
                                "choices": [
                                    {"name": "Spamming", "name_localized": "Spam (Localized)", "value": "spam"}
                                ]
                            },
                            {"name": "days"},
                            {"name": "silent"},
                            {"name": "proof"}
                        ]
                    }]
                }]
            },
            "resolved": {
                "users": {"42": {"username": "ada", "global_name": "Ada"}},
                "roles": {"77": {"name": "Mods"}},
                "channels": {"88": {"name": "mod-log"}}
            }
        });
        let data = InteractionData::from_value(&payload).expect("valid interaction data");
        assert_eq!(data.display_name(), "admin-loc");
        assert!(!data.needs_application_command());
        assert_eq!(data.options.len(), 1);
        let group = &data.options[0];
        assert_eq!(group.kind, OPTION_SUB_COMMAND_GROUP);
        assert_eq!(group.name, "users");
        let sub = &group.options[0];
        assert_eq!(sub.kind, OPTION_SUB_COMMAND);
        assert_eq!(sub.name, "ban");
        assert_eq!(sub.options.len(), 5);
        assert_eq!(sub.options[0].value, Some(InteractionOptionValue::String("42".into())));
        assert_eq!(sub.options[2].value, Some(InteractionOptionValue::Integer(7)));
        assert_eq!(sub.options[3].value, Some(InteractionOptionValue::Bool(true)));
        let resolved = data.resolved.as_deref().expect("resolved map");
        assert_eq!(resolved.users.get(&42).map(String::as_str), Some("Ada"));
        assert_eq!(resolved.roles.get(&77).map(String::as_str), Some("Mods"));
        assert_eq!(resolved.channels.get(&88).map(String::as_str), Some("mod-log"));
    }

    #[test]
    fn interaction_data_is_not_allocated_until_present_and_survives_message_update() {
        let plain = serde_json::json!({
            "id": "10", "channel_id": "20", "type": 0, "content": "hi",
            "timestamp": "2026-12-16T00:00:00Z",
            "author": {"id": "1", "username": "u"}
        });
        let parsed = Message::from_value(&plain).unwrap();
        assert!(parsed.extra.allocated_fields().is_none());

        let mut stores = crate::Stores::default();
        let cmd = serde_json::json!({
            "id": "11", "channel_id": "20", "type": 20, "content": "ok",
            "timestamp": "2026-12-16T00:00:01Z",
            "author": {"id": "2", "username": "bot", "bot": true},
            "interaction": {
                "id": "99", "type": 2, "name": "ping", "name_localized": "ping-local",
                "user": {"id": "3", "username": "grace"}
            },
            "interaction_metadata": {"type": 2, "command_type": 4}
        });
        stores.messages.entry(20).or_default().push(Message::from_value(&cmd).unwrap());
        {
            let m = &stores.messages[&20][0];
            assert_eq!(m.extra.interaction.as_ref().unwrap().0, "ping-local");
            assert_eq!(m.extra.interaction_command_type, Some(COMMAND_TYPE_PRIMARY_ENTRY_POINT));
            assert!(m.extra.interaction_data.is_none());
        }
        let fetched = InteractionData::from_value(&serde_json::json!({
            "id": "99", "name": "ping", "type": 1, "options": [],
            "application_command": {"id": "99", "name": "ping", "options": []}
        }))
        .unwrap();
        assert!(stores.set_message_interaction_data(20, 11, fetched.clone()));
        // A partial MESSAGE_UPDATE keeps the fetched interaction_data intact (module 432005).
        stores.dispatch(
            "MESSAGE_UPDATE",
            &serde_json::json!({"id": "11", "channel_id": "20", "content": "updated"}),
        );
        let m = &stores.messages[&20][0];
        assert_eq!(m.content, "updated");
        assert_eq!(m.extra.interaction_data.as_deref(), Some(&fetched));
    }
}
