//! What READY brings, read apart from the stores. Reading it is most of the work of a new session and needs nothing the
//! stores hold, so it can be done on another thread ([`Ready::read`]); the stores then only take the parts
//! (`Stores::prepare`, and the READY that follows it).

use crate::experiments::{Assignments, GuildExperiments};
use crate::fields::fields;
use crate::guild_settings::GuildSettingsStore;
use crate::pins_unread::PinStates;
use crate::read_state::ReadStates;
use crate::{Guild, Id, PrivateChannel, User, id, text};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct Ready {
    session: Option<String>,
    pub(crate) user: Option<User>,
    pub(crate) experiments: Assignments,
    pub(crate) guild_experiments: GuildExperiments,
    pub(crate) users: Vec<User>,
    pub(crate) relationships: Relationships,
    pub(crate) private_channels: Vec<PrivateChannel>,
    /// The servers with the account's own member object applied.
    pub(crate) guilds: Vec<Guild>,
    pub(crate) my_members: HashMap<Id, Value>,
    /// The server of each channel and thread.
    pub(crate) channel_guilds: HashMap<Id, Id>,
    /// With the newest message of each server channel.
    pub(crate) read_states: ReadStates,
    pub(crate) guild_settings: GuildSettingsStore,
    pub(crate) pins: PinStates,
}

/// READY's `relationships`, by what the stores keep of each person.
#[derive(Default)]
pub(crate) struct Relationships {
    pub kinds: HashMap<Id, u64>,
    pub nicknames: HashMap<Id, String>,
    pub since: HashMap<Id, String>,
    pub notes: HashMap<Id, String>,
    pub origin_apps: HashMap<Id, Id>,
    pub ignored: HashSet<Id>,
    pub spam: HashSet<Id>,
    pub ignored_pending: HashSet<Id>,
}

impl Relationships {
    fn read(list: &Value) -> Self {
        let mut read = Self::default();
        for entry in list.as_array().into_iter().flatten() {
            fields!(entry =>
                person: b"id",
                kind: b"type",
                nickname: b"nickname",
                since: b"since",
                note: b"note",
                origin_app: b"origin_application_id",
                ignored: b"user_ignored",
                spam: b"is_spam_request",
            );
            let Some(person) = id(person) else {
                continue;
            };
            let kind = kind.as_u64();
            if let Some(kind) = kind {
                read.kinds.insert(person, kind);
            }
            for (texts, field) in [
                (&mut read.nicknames, nickname),
                (&mut read.since, since),
                (&mut read.notes, note),
            ] {
                if let Some(value) = text(field) {
                    texts.insert(person, value);
                }
            }
            if let Some(app) = id(origin_app) {
                read.origin_apps.insert(person, app);
            }
            if ignored == true {
                read.ignored.insert(person);
                if kind == Some(3) {
                    read.ignored_pending.insert(person);
                }
            }
            if spam == true {
                read.spam.insert(person);
            }
        }
        read
    }
}

impl Ready {
    /// Reads the `d` of a READY.
    pub fn read(data: &Value) -> Self {
        let user = User::from_value(&data["user"]);
        let me = user.as_ref().map(|user| user.id);
        let list = data["guilds"].as_array().map_or(&[][..], Vec::as_slice);
        let mut guilds: Vec<Guild> = list.iter().filter_map(Guild::from_value).collect();
        // `merged_members` lines up with `guilds`: the current user's member object in each.
        let mut my_members = HashMap::new();
        for (guild, members) in list
            .iter()
            .zip(data["merged_members"].as_array().into_iter().flatten())
        {
            let member = members
                .as_array()
                .into_iter()
                .flatten()
                .find(|member| me.is_none() || id(&member["user_id"]) == me);
            if let (Some(guild_id), Some(member)) = (id(&guild["id"]), member) {
                if let Some(guild) = guilds.iter_mut().find(|guild| guild.id == guild_id) {
                    guild.set_my_member(member);
                }
                my_members.insert(guild_id, member.clone());
            }
        }
        let mut read_states = ReadStates::default();
        read_states.load(&data["read_state"]);
        let count = guilds
            .iter()
            .map(|guild| guild.channels.len() + guild.threads.len())
            .sum();
        let mut channel_guilds = HashMap::with_capacity(count);
        read_states.latest.reserve(count);
        for guild in &guilds {
            for channel in &guild.channels {
                channel_guilds.insert(channel.id, guild.id);
                if let Some(last) = channel.last_message_id {
                    read_states.latest.insert(channel.id, last);
                }
            }
            for thread in &guild.threads {
                channel_guilds.insert(thread.id, guild.id);
            }
        }
        let mut guild_settings = GuildSettingsStore::default();
        guild_settings.load(&data["user_guild_settings"]);
        Self {
            session: text(&data["session_id"]),
            experiments: Assignments::from_ready(
                &data["apex_experiments"],
                data["user"]["id"].as_str().unwrap_or_default(),
            )
            .with_legacy(&data["experiments"])
            .with_guild_experiments(&data["guilds"]),
            guild_experiments: GuildExperiments::from_ready(&data["guild_experiments"]),
            user,
            users: data["users"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(User::from_value)
                .collect(),
            relationships: Relationships::read(&data["relationships"]),
            private_channels: data["private_channels"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(PrivateChannel::from_value)
                .collect(),
            guilds,
            my_members,
            channel_guilds,
            read_states,
            guild_settings,
            pins: PinStates::from_ready(data),
        }
    }

    /// Whether this was read of that READY.
    pub(crate) fn is_of(&self, data: &Value) -> bool {
        self.session.is_some() && self.session.as_deref() == data["session_id"].as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Stores;
    use serde_json::json;

    fn ready(session: &str, server: &str) -> Value {
        json!({
            "session_id": session,
            "user": {"id": "1", "username": "me"},
            "users": [{"id": "2", "username": "bo"}],
            "guilds": [{
                "id": "7",
                "properties": {"name": server, "owner_id": "2"},
                "roles": [{"id": "7", "name": "@everyone", "permissions": "1024"}],
                "channels": [
                    {"id": "70", "type": 0, "name": "general", "last_message_id": "900", "last_pin_timestamp": "2026-01-02T03:04:05+00:00"},
                    {"id": "71", "type": 0, "name": "quiet"},
                ],
                "threads": [{"id": "72", "type": 11, "parent_id": "70", "name": "thread", "last_message_id": "901"}],
            }],
            "merged_members": [[{"user_id": "1", "roles": ["8"], "flags": 3}]],
            "relationships": [
                {"id": "2", "type": 1, "nickname": "Bo", "since": "2026-01-01"},
                {"id": "3", "type": 3, "user_ignored": true, "is_spam_request": true},
                {"id": "4", "note": "met", "origin_application_id": "44"},
            ],
            "private_channels": [{"id": "80", "type": 1, "recipient_ids": ["2"], "last_message_id": "5"}],
            "read_state": {"entries": [
                {"id": "70", "last_message_id": "899", "mention_count": 2},
                {"id": "7", "read_state_type": 1, "last_acked_id": "6", "badge_count": 1},
            ]},
            "user_guild_settings": {"entries": [{"guild_id": "7", "muted": true}]},
        })
    }

    /// The parts read ahead are used as they are, and only for their own READY.
    #[test]
    fn a_ready_read_ahead_is_not_read_again() {
        let data = ready("a", "from the data");
        for (ahead, session, name) in [
            (Some("a"), "a", "read ahead"),
            (Some("b"), "a", "from the data"),
            (None, "a", "from the data"),
        ] {
            let mut stores = Stores::default();
            if let Some(ahead) = ahead {
                stores.prepare(Box::new(Ready::read(&ready(ahead, "read ahead"))));
            }
            stores.dispatch("READY", &data);
            assert_eq!(stores.session_id.as_deref(), Some(session));
            assert_eq!(stores.guilds[0].name, name);
            // Used once: the next READY of that session is read.
            stores.dispatch("READY", &data);
            assert_eq!(stores.guilds[0].name, "from the data");
        }
    }

    #[test]
    fn every_part_arrives_and_what_it_replaces_is_handed_back() {
        let mut stores = Stores::default();
        for round in 0..2 {
            let data = ready(&round.to_string(), "Server");
            stores.prepare(Box::new(Ready::read(&data)));
            stores.dispatch("READY", &data);
            let guild = &stores.guilds[0];
            assert_eq!((guild.my_roles.as_slice(), guild.my_flags), (&[8][..], 3));
            assert_eq!(stores.my_members_by_guild[&7]["flags"], 3);
            assert_eq!(guild.role_permissions[&7], 1024);
            for channel in [70, 71, 72] {
                assert_eq!(stores.guild_of_channel(channel).map(|g| g.id), Some(7));
            }
            assert_eq!(stores.users.get(&2).unwrap().username, "bo");
            assert_eq!(stores.relationships, HashMap::from([(2, 1), (3, 3)]));
            assert_eq!(stores.relationship_nicknames[&2], "Bo");
            assert_eq!(stores.relationship_since[&2], "2026-01-01");
            assert_eq!(stores.relationship_notes[&4], "met");
            assert_eq!(stores.relationship_origin_apps[&4], 44);
            assert!(stores.ignored.contains(&3));
            assert!(stores.spam_relationships.contains(&3));
            assert!(stores.ignored_pending_relationships.contains(&3));
            assert_eq!(stores.private_channels[0].id, 80);
            let latest = &stores.read_states.latest;
            assert_eq!((latest[&70], latest[&72], latest[&80]), (900, 901, 5));
            assert_eq!(stores.read_states.states[&70].mention_count, 2);
            assert_eq!(stores.read_states.typed[&(7, 1)].mention_count, 1);
            assert!(stores.guild_settings.guilds[&7].muted);
            assert!(stores.pin_states.newer_than_acked(70));
            let spent = stores.take_spent().expect("what the READY replaced");
            assert_eq!(spent.guilds.len(), round);
            assert!(stores.take_spent().is_none());
        }
    }
}
