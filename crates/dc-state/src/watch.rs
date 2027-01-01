//! An account that is signed in on this device and not the one open: what a second gateway session keeps of it to tell
//! which of its messages notify, and how many mentions wait there.
//!
//! The rules are the open account's (`notifications::message_decision`, `unread::message_mention`), asked of a
//! [`Stores`] that holds only what they read. [`reads`] names those parts, so the session never builds the rest of a
//! READY. No message, member, presence or picture is kept.

use crate::{
    Id, Stores, User, id,
    notifications::{self, DeviceSettings},
    unread,
};
use chrono::{DateTime, Utc};
use dc_proto::etf::Part::{self, Keys, Whole};
use dc_proto::secrets::Token;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const PERSON: Part = Keys(&[
    ("id", Whole),
    ("username", Whole),
    ("global_name", Whole),
    ("avatar", Whole),
    ("discriminator", Whole),
    ("bot", Whole),
    ("flags", Whole),
    ("public_flags", Whole),
]);

/// A channel of a server, or a private channel: the fields either has.
const CHANNEL: Part = Keys(&[
    ("id", Whole),
    ("guild_id", Whole),
    ("type", Whole),
    ("name", Whole),
    ("parent_id", Whole),
    ("application_id", Whole),
    ("recipient_ids", Whole),
    ("recipients", PERSON),
    ("is_message_request", Whole),
    ("is_spam", Whole),
]);

const THREAD: Part = Keys(&[
    ("id", Whole),
    ("guild_id", Whole),
    ("type", Whole),
    ("name", Whole),
    ("parent_id", Whole),
    ("owner_id", Whole),
    ("member", Whole),
    ("thread_metadata", Keys(&[("archived", Whole)])),
]);

const ROLE: Part = Keys(&[("id", Whole), ("name", Whole)]);

const MEMBER: Part = Keys(&[
    ("user_id", Whole),
    ("user", Keys(&[("id", Whole)])),
    ("roles", Whole),
]);

const GUILD: Part = Keys(&[
    ("id", Whole),
    ("unavailable", Whole),
    ("joined_at", Whole),
    ("name", Whole),
    ("default_message_notifications", Whole),
    (
        "properties",
        Keys(&[("name", Whole), ("default_message_notifications", Whole)]),
    ),
    ("channels", CHANNEL),
    ("threads", THREAD),
    ("roles", ROLE),
    ("members", MEMBER),
]);

const RELATIONSHIP: Part = Keys(&[
    ("id", Whole),
    ("type", Whole),
    ("nickname", Whole),
    ("user_ignored", Whole),
    ("is_spam_request", Whole),
]);

const READY: Part = Keys(&[
    ("session_id", Whole),
    ("resume_gateway_url", Whole),
    ("qos_token", Whole),
    ("auth_token", Whole),
    ("user", PERSON),
    ("users", PERSON),
    ("user_settings_proto", Whole),
    ("user_guild_settings", Whole),
    ("notification_settings", Whole),
    (
        "read_state",
        Keys(&[(
            "entries",
            Keys(&[
                ("id", Whole),
                ("read_state_type", Whole),
                ("last_message_id", Whole),
                ("mention_count", Whole),
                ("flags", Whole),
            ]),
        )]),
    ),
    ("relationships", RELATIONSHIP),
    ("private_channels", CHANNEL),
    ("guilds", GUILD),
    ("merged_members", MEMBER),
]);

/// The part of an event the watch reads, by the event's name (`dc_gateway::Reads`).
pub fn reads(event: &str) -> Option<Part> {
    Some(match event {
        "READY" => READY,
        "READY_SUPPLEMENTAL" => Keys(&[("lazy_private_channels", CHANNEL)]),
        "GUILD_CREATE" => GUILD,
        "GUILD_UPDATE" => Keys(&[
            ("id", Whole),
            ("name", Whole),
            ("default_message_notifications", Whole),
        ]),
        "GUILD_MEMBER_UPDATE" => Keys(&[
            ("guild_id", Whole),
            ("user", Keys(&[("id", Whole)])),
            ("roles", Whole),
        ]),
        "GUILD_ROLE_UPDATE" => Keys(&[("guild_id", Whole), ("role", ROLE)]),
        "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "CHANNEL_DELETE" => CHANNEL,
        "CHANNEL_UPDATES" => Keys(&[("channels", CHANNEL)]),
        "THREAD_CREATE" | "THREAD_UPDATE" | "THREAD_DELETE" => THREAD,
        "THREAD_LIST_SYNC" => Keys(&[
            ("guild_id", Whole),
            ("threads", THREAD),
            ("members", Whole),
        ]),
        "USER_UPDATE" => PERSON,
        "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" | "RELATIONSHIP_REMOVE" => RELATIONSHIP,
        "MESSAGE_CREATE"
        | "MESSAGE_ACK"
        | "GUILD_DELETE"
        | "GUILD_ROLE_DELETE"
        | "THREAD_MEMBER_UPDATE"
        | "THREAD_MEMBERS_UPDATE"
        | "CHANNEL_RECIPIENT_ADD"
        | "CHANNEL_RECIPIENT_REMOVE"
        | "USER_GUILD_SETTINGS_UPDATE"
        | "USER_SETTINGS_PROTO_UPDATE"
        | "NOTIFICATION_SETTINGS_UPDATE" => Whole,
        _ => return None,
    })
}

/// What an event of the account means for the open window.
#[derive(Debug, Default, PartialEq)]
pub struct Heard {
    /// The message it brought notifies.
    pub notify: bool,
    /// A channel the account read somewhere: what was shown for it goes.
    pub read: Option<Id>,
    /// The mentions that wait, when their number changed.
    pub mentions: Option<u64>,
}

#[derive(Default)]
pub struct Watch {
    stores: Stores,
    /// The names READY lists, until the private channels came and the few that are needed are known.
    people: HashMap<Id, User>,
    mentions: u64,
}

impl Watch {
    pub fn stores(&self) -> &Stores {
        &self.stores
    }

    /// The authors whose messages are kept silent on this device, whichever account hears them.
    pub fn silence(&mut self, silenced: Option<fn(Id) -> bool>) {
        self.stores.silenced_author = silenced;
    }

    /// The token READY hands out in place of the one the session opened with (`UPDATE_TOKEN`, module 225123).
    pub fn renewed_token(name: &str, data: &Value) -> Option<Token> {
        (name == "READY").then(|| data["auth_token"].as_str().map(Token::new))?
    }

    pub fn dispatch(&mut self, name: &str, data: &mut Value, now: DateTime<Utc>) -> Heard {
        let mut heard = Heard::default();
        match name {
            "READY" => self.ready(data),
            "READY_SUPPLEMENTAL" => {
                self.stores.dispatch(name, data);
                self.name_groups();
                self.people = HashMap::new();
            }
            "MESSAGE_CREATE" => {
                // Do Not Disturb and Focus Mode are the account's own; the device's switches are asked by the app.
                let device = DeviceSettings {
                    quiet_mode: self.stores.notification_quiet_mode(),
                    ..DeviceSettings::default()
                };
                heard.notify = notifications::message_decision(
                    &self.stores,
                    data,
                    None,
                    false,
                    device,
                    now,
                )
                .desktop;
                self.count(data, now);
            }
            "MESSAGE_ACK" => {
                self.stores.dispatch(name, data);
                heard.read = id(&data["channel_id"]);
            }
            // Other people's roles say nothing about this account.
            "GUILD_MEMBER_UPDATE" if !self.is_me(&data["user"]["id"]) => return heard,
            // The names of the account's own roles are the ones that can be pinged at it.
            "GUILD_ROLE_UPDATE" if !self.has_role(data) => return heard,
            "GUILD_CREATE" => {
                keep_own_roles(data, |guild| {
                    self.stores.my_members_by_guild.get(&guild).cloned()
                });
                self.stores.dispatch(name, data);
                self.shrink();
            }
            _ => self.stores.dispatch(name, data),
        }
        self.forget_read();
        let mentions = self.waiting();
        if mentions != self.mentions {
            self.mentions = mentions;
            heard.mentions = Some(mentions);
        }
        heard
    }

    fn is_me(&self, user: &Value) -> bool {
        self.stores.current_user.as_ref().map(|me| me.id) == id(user)
    }

    fn has_role(&self, data: &Value) -> bool {
        id(&data["guild_id"])
            .and_then(|guild| self.stores.guild(guild))
            .zip(id(&data["role"]["id"]))
            .is_some_and(|(guild, role)| guild.my_roles.contains(&role))
    }

    /// A new session starts over: nothing of the last one is left to disagree with it.
    fn ready(&mut self, data: &mut Value) {
        let silenced = self.stores.silenced_author;
        self.stores = Stores::default();
        self.stores.silenced_author = silenced;
        self.people = data["users"]
            .take()
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(User::from_value)
            .map(|user| (user.id, user))
            .collect();
        // An account reads thousands of channels in its years; the ones with a mention waiting are a handful.
        if let Some(entries) = data["read_state"]["entries"].as_array_mut() {
            entries.retain(|entry| {
                entry["read_state_type"].as_u64().unwrap_or(0) == 0
                    && entry["mention_count"].as_u64().unwrap_or(0) > 0
            });
        }
        let me = id(&data["user"]["id"]);
        let mine: HashMap<Id, Value> = data["guilds"]
            .as_array()
            .into_iter()
            .flatten()
            .zip(data["merged_members"].as_array().into_iter().flatten())
            .filter_map(|(guild, members)| {
                let member = members
                    .as_array()?
                    .iter()
                    .find(|member| id(&member["user_id"]) == me)?;
                Some((id(&guild["id"])?, member.clone()))
            })
            .collect();
        for guild in data["guilds"].as_array_mut().into_iter().flatten() {
            keep_own_roles(guild, |guild| mine.get(&guild).cloned());
        }
        self.stores.dispatch("READY", data);
        self.stores.take_spent();
        self.name_groups();
        self.shrink();
    }

    /// A group without a name is called by its people; everybody else's name comes with their message. The private
    /// channels are in READY or in the supplement.
    fn name_groups(&mut self) {
        let needed: HashSet<Id> = self
            .stores
            .private_channels
            .iter()
            .filter(|channel| channel.kind == 3 && channel.name.is_none())
            .flat_map(|channel| channel.recipients.iter().copied())
            .collect();
        for id in needed {
            if let Some(user) = self.people.remove(&id) {
                self.stores.users.insert(id, user);
            }
        }
    }

    /// The badge's count (`unread::message_mention`), without keeping the message.
    fn count(&mut self, message: &Value, now: DateTime<Utc>) {
        let (Some(channel), Some(message_id)) = (id(&message["channel_id"]), id(&message["id"]))
        else {
            return;
        };
        let mention = unread::message_mention(&self.stores, message, now);
        let mine = self.is_me(&message["author"]["id"]) && message["type"].as_u64() != Some(46);
        if mine || mention.is_some() {
            self.stores
                .read_states
                .message_created(channel, message_id, mention, mine);
        }
    }

    /// A channel with nothing waiting has no entry.
    fn forget_read(&mut self) {
        let read_states = &mut self.stores.read_states;
        read_states.states.retain(|_, state| state.mention_count > 0);
        read_states.latest.clear();
        read_states.opened.clear();
    }

    /// The mentions in the servers and private channels the account is in.
    fn waiting(&self) -> u64 {
        let stores = &self.stores;
        stores
            .read_states
            .states
            .iter()
            .filter(|(channel, _)| {
                stores
                    .private_channels
                    .iter()
                    .find(|known| known.id == **channel)
                    .map_or_else(
                        || stores.guild_of_channel(**channel).is_some(),
                        |known| !known.is_request(),
                    )
            })
            .map(|(_, state)| state.mention_count)
            .sum()
    }

    /// The tables grew while a READY was read into them; what they hold now is what they need.
    fn shrink(&mut self) {
        let stores = &mut self.stores;
        for guild in &mut stores.guilds {
            guild.channels.shrink_to_fit();
            guild.threads.shrink_to_fit();
            guild.role_permissions = HashMap::new();
            guild.role_info = HashMap::new();
            guild.roles.shrink_to_fit();
        }
        stores.channel_guilds.shrink_to_fit();
        stores.relationships.shrink_to_fit();
        stores.voice_states = Default::default();
    }
}

/// Leaves the roles of `guild` that the account has: their names are read when one is mentioned.
fn keep_own_roles(guild: &mut Value, member: impl Fn(Id) -> Option<Value>) {
    let Some(member) = id(&guild["id"]).and_then(member) else {
        return;
    };
    let own: HashSet<Id> = member["roles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(id)
        .collect();
    if let Some(roles) = guild["roles"].as_array_mut() {
        roles.retain(|role| id(&role["id"]).is_some_and(|role| own.contains(&role)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings;
    use dc_proto::etf;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        "2026-01-01T00:00:00Z".parse().unwrap()
    }

    /// The event as the session hands it on: packed, and read as far as [`reads`] says.
    fn read(name: &str, data: &Value) -> Option<Value> {
        let frame = json!({"op": 0, "s": 1, "t": name, "d": data});
        etf::unpack_frame(&etf::pack(&frame), reads).unwrap().data
    }

    fn hear(watch: &mut Watch, name: &str, data: Value) -> Heard {
        let mut data = read(name, &data).expect("an event the watch reads");
        watch.dispatch(name, &mut data, now())
    }

    fn channel(id: &str, name: &str, kind: u64, parent: Option<&str>) -> Value {
        json!({"id": id, "name": name, "type": kind, "parent_id": parent, "position": 1, "topic": "about it",
            "last_message_id": "900", "permission_overwrites": [{"id": "10", "type": 0, "allow": "1024", "deny": "0"}]})
    }

    /// Server 10 notifies for every message, server 20 for mentions, server 30 is muted. The account is person 1.
    fn ready() -> Value {
        let guild = |id: &str, level: u64, channels: Value| {
            json!({"id": id, "joined_at": "2024-01-01T00:00:00Z", "member_count": 9, "emojis": [{"id": "5", "name": "x"}],
                "properties": {"name": format!("Server {id}"), "icon": "abc", "default_message_notifications": level},
                "channels": channels, "threads": [],
                "roles": [{"id": id, "name": "@everyone", "permissions": "1024"}, {"id": format!("{id}1"), "name": "mine", "permissions": "0"},
                    {"id": format!("{id}2"), "name": "theirs", "permissions": "0"}]})
        };
        let member = |guild: &str| json!([{"user_id": "1", "roles": [format!("{guild}1")]}]);
        json!({
            "session_id": "s", "user": {"id": "1", "username": "me"}, "auth_token": null, "user_settings_proto": "",
            "users": [{"id": "2", "username": "two", "global_name": "Two"}, {"id": "3", "username": "three"}, {"id": "4", "username": "four"}],
            "guilds": [
                guild("10", 0, json!([channel("100", "text", 4, None), channel("101", "general", 0, Some("100")), channel("102", "quiet", 0, Some("100"))])),
                guild("20", 1, json!([channel("201", "general", 0, None)])),
                guild("30", 0, json!([channel("301", "general", 0, None)])),
            ],
            "merged_members": [member("10"), member("20"), member("30")],
            "relationships": [{"id": "2", "type": 1}, {"id": "4", "type": 2}],
            "user_guild_settings": {"entries": [
                {"guild_id": "10", "muted": false, "message_notifications": 3, "channel_overrides": [{"channel_id": "102", "muted": true, "message_notifications": 3}]},
                {"guild_id": "30", "muted": true, "message_notifications": 3, "channel_overrides": []},
            ]},
            "read_state": {"entries": [
                {"id": "101", "mention_count": 2, "last_message_id": "800"}, {"id": "201", "mention_count": 0, "last_message_id": "800"},
                {"id": "999", "mention_count": 5, "last_message_id": "800"}, {"id": "1", "read_state_type": 2, "mention_count": 7, "last_acked_id": "1"},
            ]},
            "private_channels": [], "presences": [], "experiments": [[1, 2, 3]],
        })
    }

    fn supplement() -> Value {
        json!({"lazy_private_channels": [
            {"id": "40", "type": 1, "recipient_ids": ["2"], "last_message_id": "900"},
            {"id": "41", "type": 3, "recipient_ids": ["2", "3"], "last_message_id": "900"},
        ], "merged_presences": {"friends": [], "guilds": []}})
    }

    fn message(channel: &str, author: &str) -> Value {
        json!({"id": "1000", "channel_id": channel, "type": 0, "flags": 0, "content": "hello", "mentions": [], "mention_roles": [],
            "mention_everyone": false, "author": {"id": author, "username": "someone"}, "timestamp": "2026-01-01T00:00:00Z"})
    }

    fn mentioning(channel: &str, author: &str) -> Value {
        let mut message = message(channel, author);
        message["mentions"] = json!([{"id": "1", "username": "me"}]);
        message
    }

    fn watch() -> Watch {
        let mut watch = Watch::default();
        hear(&mut watch, "READY", ready());
        hear(&mut watch, "READY_SUPPLEMENTAL", supplement());
        watch
    }

    #[test]
    fn a_message_notifies_as_it_would_with_the_account_open() {
        let mut open = Stores::default();
        open.dispatch("READY", &ready());
        open.dispatch("READY_SUPPLEMENTAL", &supplement());
        let with_role = |channel: &str, role: &str| {
            let mut message = message(channel, "3");
            message["mention_roles"] = json!([role]);
            message
        };
        let everyone = |channel: &str| {
            let mut message = message(channel, "3");
            message["mention_everyone"] = json!(true);
            message
        };
        let mut silent = message("101", "3");
        silent["flags"] = json!(4096);
        for (what, message, expected) in [
            ("every message of the server", message("101", "3"), true),
            ("a silent message", silent, false),
            ("a muted channel", message("102", "3"), false),
            ("a server on mentions", message("201", "3"), false),
            ("a mention there", mentioning("201", "3"), true),
            ("a mention of its role there", with_role("201", "201"), true),
            ("a mention of another role", with_role("201", "202"), false),
            ("everyone there", everyone("201"), true),
            ("a muted server", message("301", "3"), false),
            ("a direct message", message("40", "2"), true),
            ("a group", message("41", "3"), true),
            ("its own message", message("101", "1"), false),
            ("a blocked person", mentioning("101", "4"), false),
            ("a channel it cannot know", message("777", "3"), false),
        ] {
            let decided =
                notifications::message_decision(&open, &message, None, false, DeviceSettings::default(), now());
            assert_eq!(decided.desktop, expected, "{what}, with the account open");
            // A watch of its own: the count of one message is no matter of the next.
            let heard = hear(&mut watch(), "MESSAGE_CREATE", message);
            assert_eq!(heard.notify, expected, "{what}, beside another account");
        }
    }

    #[test]
    fn do_not_disturb_and_focus_mode_of_the_account_keep_it_silent() {
        let mut watch = watch();
        assert!(hear(&mut watch, "MESSAGE_CREATE", message("40", "2")).notify);
        let (dnd, _) = settings::set_status(&[], "dnd", 0, 10);
        hear(&mut watch, "USER_SETTINGS_PROTO_UPDATE", json!({"settings": {"type": 1, "proto": dnd}, "partial": true}));
        let heard = hear(&mut watch, "MESSAGE_CREATE", message("40", "2"));
        assert!(!heard.notify);
        assert_eq!(heard.mentions, Some(4), "it still waits there");

        let mut ready = ready();
        ready["user_settings_proto"] = json!(settings::encode_varint_at(&[7, 5], 1, 1));
        hear(&mut watch, "READY", ready);
        hear(&mut watch, "READY_SUPPLEMENTAL", supplement());
        assert!(!hear(&mut watch, "MESSAGE_CREATE", message("40", "2")).notify);
    }

    #[test]
    fn the_mentions_that_wait_are_counted_until_they_are_read() {
        let mut watch = Watch::default();
        // Two in a channel the account is in; those of a channel it left and of another kind of entry are not.
        assert_eq!(hear(&mut watch, "READY", ready()).mentions, Some(2));
        assert_eq!(hear(&mut watch, "READY_SUPPLEMENTAL", supplement()).mentions, None);
        assert_eq!(hear(&mut watch, "MESSAGE_CREATE", mentioning("101", "3")).mentions, Some(3));
        assert_eq!(hear(&mut watch, "MESSAGE_CREATE", message("101", "3")).mentions, None);
        assert_eq!(hear(&mut watch, "MESSAGE_CREATE", message("40", "2")).mentions, Some(4));
        let heard = hear(&mut watch, "MESSAGE_ACK", json!({"channel_id": "101", "message_id": "1000", "version": 1}));
        assert_eq!(heard, Heard { read: Some(101), mentions: Some(1), ..Heard::default() });
        // An answer from another device reads the channel.
        assert_eq!(hear(&mut watch, "MESSAGE_CREATE", message("40", "1")).mentions, Some(0));
        assert_eq!(hear(&mut watch, "MESSAGE_CREATE", mentioning("201", "3")).mentions, Some(1));
        assert_eq!(hear(&mut watch, "GUILD_DELETE", json!({"id": "20"})).mentions, Some(0));
    }

    #[test]
    fn a_change_of_the_settings_or_of_the_own_roles_counts_at_once() {
        let mut watch = watch();
        let mut to_role = message("201", "3");
        to_role["mention_roles"] = json!(["202"]);
        assert!(!hear(&mut watch, "MESSAGE_CREATE", to_role.clone()).notify);
        let member = |user: &str| json!({"guild_id": "20", "user": {"id": user, "username": "x"}, "roles": ["202"], "nick": null});
        hear(&mut watch, "GUILD_MEMBER_UPDATE", member("3"));
        assert!(!hear(&mut watch, "MESSAGE_CREATE", to_role.clone()).notify);
        hear(&mut watch, "GUILD_MEMBER_UPDATE", member("1"));
        assert!(hear(&mut watch, "MESSAGE_CREATE", to_role).notify);

        hear(&mut watch, "USER_GUILD_SETTINGS_UPDATE", json!({"guild_id": "10", "muted": true, "message_notifications": 3, "channel_overrides": []}));
        assert!(!hear(&mut watch, "MESSAGE_CREATE", message("101", "3")).notify);
        hear(&mut watch, "RELATIONSHIP_ADD", json!({"id": "2", "type": 2, "user": {"id": "2", "username": "two"}}));
        assert!(!hear(&mut watch, "MESSAGE_CREATE", message("40", "2")).notify);
    }

    #[test]
    fn channels_that_come_later_are_known() {
        let mut watch = watch();
        hear(&mut watch, "CHANNEL_CREATE", json!({"id": "103", "guild_id": "10", "type": 0, "name": "new", "position": 3}));
        assert!(hear(&mut watch, "MESSAGE_CREATE", message("103", "3")).notify);
        hear(&mut watch, "CHANNEL_CREATE", json!({"id": "42", "type": 1, "recipients": [{"id": "3", "username": "three"}]}));
        assert!(hear(&mut watch, "MESSAGE_CREATE", message("42", "3")).notify);
        let mut server = ready()["guilds"][0].clone();
        server["id"] = json!("50");
        server["channels"] = json!([channel("501", "general", 0, None)]);
        server["members"] = json!([{"user": {"id": "1"}, "roles": []}]);
        hear(&mut watch, "GUILD_CREATE", server);
        assert!(hear(&mut watch, "MESSAGE_CREATE", message("501", "3")).notify);
    }

    #[test]
    fn only_what_the_rules_and_the_titles_read_is_kept() {
        let mut watch = watch();
        for _ in 0..3 {
            hear(&mut watch, "MESSAGE_CREATE", message("101", "3"));
            hear(&mut watch, "MESSAGE_CREATE", message("301", "3"));
        }
        let stores = watch.stores();
        let server = stores.guild(10).unwrap();
        assert_eq!(server.name, "Server 10");
        assert_eq!(server.icon, None);
        assert_eq!(server.roles.keys().copied().collect::<Vec<_>>(), [101]);
        assert!(server.channels.iter().all(|channel| channel.topic.is_none() && channel.overwrites.is_empty()));
        // The two people of the group without a name; the friends of the account and the authors are not kept.
        let mut people: Vec<Id> = stores.users.keys().copied().filter(|id| *id != 1).collect();
        people.sort_unstable();
        assert_eq!(people, [2, 3]);
        // The channels with a mention waiting; one of them in no server that is known (yet), so it is not counted.
        let mut waiting: Vec<Id> = stores.read_states.states.keys().copied().collect();
        waiting.sort_unstable();
        assert_eq!(waiting, [101, 999]);
        assert!(stores.read_states.latest.is_empty());
        assert!(watch.people.is_empty());
        for name in ["PRESENCE_UPDATE", "TYPING_START", "MESSAGE_UPDATE", "VOICE_STATE_UPDATE", "GUILD_MEMBERS_CHUNK"] {
            assert!(reads(name).is_none(), "{name}");
        }
    }

    #[test]
    fn a_renewed_token_is_handed_on_only_from_ready() {
        let ready = read("READY", &json!({"auth_token": "renewed"})).unwrap();
        assert_eq!(Watch::renewed_token("READY", &ready).map(|token| token.expose().to_owned()), Some("renewed".to_owned()));
        assert!(Watch::renewed_token("READY", &json!({"auth_token": null})).is_none());
        assert!(Watch::renewed_token("GUILD_CREATE", &json!({"auth_token": "x"})).is_none());
    }
}
