//! `GuildMemberStore`: the members this session has seen, per guild, in the order they arrived. Members come from
//! `GUILD_MEMBERS_CHUNK` (op 8 answers), `GUILD_CREATE`, the member list, `GUILD_MEMBER_ADD`/`UPDATE`/`REMOVE` and the
//! `member` of a `MESSAGE_CREATE`.

use crate::fields::{fields, sent};
use crate::{Id, User, id, set, set_text};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Member {
    pub user: User,
    pub nick: Option<String>,
    pub avatar: Option<String>,
    pub avatar_decoration: Option<crate::collectibles::AvatarDecoration>,
    pub roles: Vec<Id>,
    pub joined_at: Option<String>,
    /// `pending`: still in rules screening, so not mentionable (`isPending`).
    pub pending: bool,
    /// The member's own `display_name_styles`, which wins over the user's (609425).
    pub display_name_styles: Option<crate::display_name_styles::DisplayNameStyles>,
    /// `communication_disabled_until`: when the member's timeout ends (ISO 8601), if one is set.
    pub timeout_until: Option<String>,
    /// `unusual_dm_activity_until` (`unusualDMActivityUntil` of module 696451, read from the member objects by module
    /// 225123): until when the member is flagged for unusual DM activity (ISO 8601), which Mod View shows.
    pub unusual_dm_activity_until: Option<String>,
    /// Member flags (`flags`); bit 2 is `BYPASSES_VERIFICATION`, which Verify Member sets (module 340837).
    pub flags: u64,
    pub premium_since: Option<String>,
}

/// The ids of a list, in the place of those there; tells whether they are others.
pub(crate) fn set_ids(slot: &mut Vec<Id>, value: &Value) -> bool {
    let ids = || value.as_array().into_iter().flatten().filter_map(id);
    let changed = !ids().eq(slot.iter().copied());
    if changed {
        *slot = ids().collect();
    }
    changed
}

impl Member {
    /// A gateway member object (`{user, nick, roles, pending, ...}`); `user` may be given apart, as a message does.
    pub fn from_value(member: &Value, user: Option<&Value>) -> Option<Self> {
        let user = User::from_value(user.unwrap_or(&member["user"]))?;
        Some(Self::from_value_with_user(member, user))
    }

    pub(crate) fn from_value_with_user(member: &Value, user: User) -> Self {
        let mut read = Self {
            user,
            nick: None,
            avatar: None,
            avatar_decoration: None,
            roles: Vec::new(),
            joined_at: None,
            pending: false,
            display_name_styles: None,
            timeout_until: None,
            unusual_dm_activity_until: None,
            flags: 0,
            premium_since: None,
        };
        read.update(member);
        read
    }

    /// Reads a member object into the member it is about, all but the user, and tells whether that changed it. What the
    /// object does not mention stays known (no `roles` says nothing about the roles, it is not "no roles"); only an
    /// explicit null removes it. `pending` and the unusual DM activity are not kept that way.
    fn update(&mut self, member: &Value) -> bool {
        fields!(member =>
            nick: b"nick",
            avatar: b"avatar",
            decoration: b"avatar_decoration_data",
            roles: b"roles",
            joined_at: b"joined_at",
            pending: b"pending",
            styles: b"display_name_styles",
            timeout_until: b"communication_disabled_until",
            unusual_dm_activity_until: b"unusual_dm_activity_until",
            flags: b"flags",
            premium_since: b"premium_since",
        );
        let mut changed = set(&mut self.pending, pending.as_bool().unwrap_or(false))
            | set_text(
                &mut self.unusual_dm_activity_until,
                unusual_dm_activity_until,
            );
        for (slot, field) in [
            (&mut self.nick, nick),
            (&mut self.avatar, avatar),
            (&mut self.joined_at, joined_at),
            (&mut self.timeout_until, timeout_until),
            (&mut self.premium_since, premium_since),
        ] {
            changed |= sent(field) && set_text(slot, field);
        }
        if sent(decoration) {
            changed |= set(
                &mut self.avatar_decoration,
                crate::collectibles::AvatarDecoration::from_value(decoration),
            );
        }
        if sent(roles) {
            changed |= set_ids(&mut self.roles, roles);
        }
        if sent(styles) {
            changed |= set(
                &mut self.display_name_styles,
                crate::display_name_styles::DisplayNameStyles::from_value(styles),
            );
        }
        if sent(flags) {
            changed |= set(&mut self.flags, flags.as_u64().unwrap_or(0));
        }
        changed
    }

    /// The member as a gateway member object that `from_value` reads back: what the start cache keeps of the open
    /// channel's authors. The decoration and the name styles are left out; the live member brings them.
    pub fn to_cache_value(&self) -> Value {
        let roles: Vec<String> = self.roles.iter().map(Id::to_string).collect();
        serde_json::json!({
            "user": self.user.to_cache_value(),
            "nick": self.nick,
            "avatar": self.avatar,
            "roles": roles,
            "joined_at": self.joined_at,
            "pending": self.pending,
            "communication_disabled_until": self.timeout_until,
            "flags": self.flags,
            "premium_since": self.premium_since,
        })
    }

    /// The nickname to show, `None` also where a name of this client alone stands in for it ([`crate::aliases`]).
    pub fn shown_nick(&self) -> Option<&str> {
        self.nick
            .as_deref()
            .filter(|_| !crate::aliases::hides_nick(self.user.id))
    }

    /// `GUILD_MEMBER_AVATAR`, module 486020. No override means use the user's global avatar.
    pub fn avatar_url(&self, guild: Id) -> Option<String> {
        let hash = self.avatar.as_ref()?;
        Some(format!(
            "https://cdn.discordapp.com/guilds/{guild}/users/{}/avatars/{hash}.webp?size=128",
            self.user.id
        ))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuildMembers {
    guilds: HashMap<Id, Vec<Member>>,
    /// Guild to user id to the member's position in `guilds`, so an upsert or lookup is not a scan.
    index: HashMap<Id, HashMap<Id, usize>>,
    /// Counts the members added, changed or removed that something asked for (`revision`).
    revision: u64,
    asked: Asked,
}

/// The members something asked for (`GuildMembers::get`, found or not) and the guilds whose whole list was read
/// (`GuildMembers::of`): a change of any other member shows nowhere. Not part of the store's value.
#[derive(Debug, Default)]
struct Asked {
    members: std::sync::Mutex<std::collections::HashSet<(Id, Id)>>,
    guilds: std::sync::Mutex<std::collections::HashSet<Id>>,
}

impl Asked {
    fn members(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<(Id, Id)>> {
        self.members
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn guilds(&self) -> std::sync::MutexGuard<'_, std::collections::HashSet<Id>> {
        self.guilds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn has(&self, guild: Id, user: Id) -> bool {
        self.guilds().contains(&guild) || self.members().contains(&(guild, user))
    }
}

impl Clone for Asked {
    fn clone(&self) -> Self {
        Self {
            members: std::sync::Mutex::new(self.members().clone()),
            guilds: std::sync::Mutex::new(self.guilds().clone()),
        }
    }
}

impl PartialEq for Asked {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl GuildMembers {
    /// The guild's members in arrival order. Every member of the guild counts as asked for from here on.
    pub fn of(&self, guild: Id) -> &[Member] {
        self.asked.guilds().insert(guild);
        self.guilds.get(&guild).map_or(&[], Vec::as_slice)
    }

    /// `of` for a reader that shows none of them: the members do not count as asked for.
    pub fn known(&self, guild: Id) -> &[Member] {
        self.guilds.get(&guild).map_or(&[], Vec::as_slice)
    }

    /// The member, remembered as asked for whether known or not (`revision`).
    pub fn get(&self, guild: Id, user: Id) -> Option<&Member> {
        self.asked.members().insert((guild, user));
        self.find(guild, user)
    }

    /// `get` for the store's own use: it does not count as asking.
    pub(super) fn find(&self, guild: Id, user: Id) -> Option<&Member> {
        let at = *self.index.get(&guild)?.get(&user)?;
        self.guilds.get(&guild)?.get(at)
    }

    fn find_mut(&mut self, guild: Id, user: Id) -> Option<&mut Member> {
        let at = *self.index.get(&guild)?.get(&user)?;
        self.guilds.get_mut(&guild)?.get_mut(at)
    }

    /// Message member objects may omit the avatar; only an explicit null removes it.
    pub fn apply_member(&mut self, guild: Id, value: &Value, user: Option<&Value>) {
        let user = user.unwrap_or(&value["user"]);
        let Some(user_id) = id(&user["id"]).filter(|_| user["username"].is_string()) else {
            return;
        };
        match self.find_mut(guild, user_id) {
            Some(known) => {
                let changed = known.user.update(user) | known.update(value);
                self.count(changed, guild, user_id);
            }
            None => {
                if let Some(member) = Member::from_value(value, Some(user)) {
                    self.upsert(guild, member);
                }
            }
        }
    }

    /// Applies a guild member whose `user` was hydrated out-of-band (such as `READY` or `READY_SUPPLEMENTAL`
    /// `merged_members`, which carry `user_id` referencing `READY.users`).
    pub fn apply_member_with_user(&mut self, guild: Id, value: &Value, mut user: User) {
        let user_id = user.id;
        match self.find_mut(guild, user_id) {
            Some(known) => {
                if user.display_name_styles.is_none() {
                    user.display_name_styles = known.user.display_name_styles.clone();
                }
                if user.nameplate.is_none() {
                    user.nameplate = known.user.nameplate.clone();
                }
                if user.tag.is_none() {
                    user.tag = known.user.tag.clone();
                }
                let changed = set(&mut known.user, user) | known.update(value);
                self.count(changed, guild, user_id);
            }
            None => self.upsert(guild, Member::from_value_with_user(value, user)),
        }
    }

    /// A member changed: counted when something asked for them.
    fn count(&mut self, changed: bool, guild: Id, user: Id) {
        self.revision += u64::from(changed && self.asked.has(guild, user));
    }

    /// Adds the member, or replaces the one already known (keeping its place).
    pub fn upsert(&mut self, guild: Id, member: Member) {
        let asked = self.asked.has(guild, member.user.id);
        let list = self.guilds.entry(guild).or_default();
        let index = self.index.entry(guild).or_default();
        match index.get(&member.user.id) {
            Some(at) => {
                if list[*at] != member {
                    list[*at] = member;
                    self.revision += u64::from(asked);
                }
            }
            None => {
                index.insert(member.user.id, list.len());
                list.push(member);
                self.revision += u64::from(asked);
            }
        }
    }

    /// Goes up each time a member that something asked for (`get`, `of`) is added, changed or removed: the same
    /// number before and after an event means the event left every member that can be on screen as it was.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn remove(&mut self, guild: Id, user: Id) {
        if let (Some(list), Some(index)) = (self.guilds.get_mut(&guild), self.index.get_mut(&guild))
            && let Some(at) = index.remove(&user)
        {
            // Later members shift down one place, keeping arrival order.
            list.remove(at);
            self.revision += u64::from(self.asked.has(guild, user));
            for position in index.values_mut().filter(|position| **position > at) {
                *position -= 1;
            }
        }
    }

    pub fn drop_guild(&mut self, guild: Id) {
        self.guilds.remove(&guild);
        self.index.remove(&guild);
        self.asked.guilds().remove(&guild);
        self.asked.members().retain(|(asked, _)| *asked != guild);
    }

    /// Total cached member entries across all guilds.
    pub fn total_len(&self) -> usize {
        self.guilds.values().map(Vec::len).sum()
    }

    /// Backing slots reserved by member vectors, including unused capacity.
    pub fn total_capacity(&self) -> usize {
        self.guilds.values().map(Vec::capacity).sum()
    }

    /// Every user id present in any cached guild member list.
    pub(crate) fn user_ids(&self) -> impl Iterator<Item = Id> + '_ {
        self.guilds
            .values()
            .flat_map(|list| list.iter().map(|member| member.user.id))
    }

    /// The guilds with a known member who is not one of `users`.
    pub(crate) fn guilds_beside<'a>(
        &'a self,
        users: &'a std::collections::HashSet<Id>,
    ) -> impl Iterator<Item = Id> + 'a {
        self.index
            .iter()
            .filter(|(_, index)| index.keys().any(|user| !users.contains(user)))
            .map(|(&guild, _)| guild)
    }

    /// Prunes oldest unprotected member entries down to `max_members`, evicting non-active guilds first,
    /// rebuilding indices, dropping empty guilds, and shrinking sparse backing allocations.
    pub fn prune_to(
        &mut self,
        max_members: usize,
        active_guilds: &std::collections::HashSet<Id>,
        is_protected: impl Fn(Id, Id) -> bool,
    ) -> usize {
        let total = self.total_len();
        let mut removed = 0;
        if total > max_members {
            let excess = total - max_members;
            let mut candidates: Vec<(bool, usize, Id, Id)> = Vec::new();
            // The index names everyone without a look at the members themselves.
            for (&guild, index) in &self.index {
                let active = active_guilds.contains(&guild);
                for (&user, &pos) in index {
                    if !is_protected(guild, user) {
                        candidates.push((active, pos, guild, user));
                    }
                }
            }
            candidates.sort_unstable();
            let mut drop_by_guild: HashMap<Id, std::collections::HashSet<Id>> = HashMap::new();
            for (_, _, guild, user) in candidates.into_iter().take(excess) {
                drop_by_guild.entry(guild).or_default().insert(user);
            }
            let mut empty_guilds = Vec::new();
            for (guild, users) in drop_by_guild {
                // What is evicted is on no screen (`is_protected`): it comes back as a member nobody asked for.
                self.asked
                    .members()
                    .retain(|(asked, user)| *asked != guild || !users.contains(user));
                if let (Some(list), Some(index)) =
                    (self.guilds.get_mut(&guild), self.index.get_mut(&guild))
                {
                    let before = list.len();
                    list.retain(|member| !users.contains(&member.user.id));
                    removed += before - list.len();
                    if list.is_empty() {
                        empty_guilds.push(guild);
                    } else {
                        index.clear();
                        for (pos, member) in list.iter().enumerate() {
                            index.insert(member.user.id, pos);
                        }
                        // A single member page is often just 100 rows. Even
                        // below the generic 256-slot threshold, the spare
                        // capacity can span many pages for every visited guild.
                        let spare = list.capacity() - list.len();
                        if !active_guilds.contains(&guild)
                            && spare > list.len()
                            && spare.saturating_mul(size_of::<Member>()) >= 4096
                        {
                            list.shrink_to(4);
                            index.shrink_to(4);
                        } else {
                            crate::shrink_vec_if_sparse(list);
                            crate::shrink_map_if_sparse(index);
                        }
                    }
                }
            }
            for guild in empty_guilds {
                self.guilds.remove(&guild);
                self.index.remove(&guild);
                self.asked.guilds().remove(&guild);
            }
        }
        crate::shrink_map_if_sparse(&mut self.guilds);
        crate::shrink_map_if_sparse(&mut self.index);
        removed
    }

    /// `GUILD_MEMBERS_CHUNK`, `GUILD_CREATE` and anything else that carries a `members` array for one guild.
    pub fn apply_list(&mut self, guild: Id, members: &Value) {
        for member in members.as_array().into_iter().flatten() {
            self.apply_member(guild, member, None);
        }
    }

    /// The members the lazy member list carries (`SYNC` items, `INSERT` and `UPDATE` items).
    pub fn apply_list_update(&mut self, guild: Id, data: &Value) {
        for op in data["ops"].as_array().into_iter().flatten() {
            let items = op["items"]
                .as_array()
                .into_iter()
                .flatten()
                .chain(std::iter::once(&op["item"]));
            for item in items {
                if let Some(member) = item.get("member") {
                    self.apply_member(guild, member, None);
                }
            }
        }
    }

    fn apply_voice_state_member(&mut self, guild: Id, state: &Value) {
        let member = &state["member"];
        // A full embedded member is available before a profile lookup or member-list update.
        // Some events carry only the account. Leave those to the usual member lookup.
        if member["roles"].is_array() && id(&member["user"]["id"]) == id(&state["user_id"]) {
            self.apply_member(guild, member, None);
        }
    }

    pub fn dispatch(&mut self, name: &str, data: &Value) {
        if name == "READY_SUPPLEMENTAL" {
            for guild in data["guilds"].as_array().into_iter().flatten() {
                if let (Some(guild_id), Some(states)) =
                    (id(&guild["id"]), guild["voice_states"].as_array())
                {
                    for state in states {
                        self.apply_voice_state_member(guild_id, state);
                    }
                }
            }
            return;
        }
        let Some(guild) = id(&data["guild_id"]).or_else(|| id(&data["id"])) else {
            return;
        };
        match name {
            "GUILD_CREATE" => {
                self.apply_list(guild, &data["members"]);
                for state in data["voice_states"].as_array().into_iter().flatten() {
                    self.apply_voice_state_member(guild, state);
                }
            }
            "PASSIVE_UPDATE_V1" | "PASSIVE_UPDATE_V2" => {
                self.apply_list(guild, &data["updated_members"]);
                for state in data["updated_voice_states"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    self.apply_voice_state_member(guild, state);
                }
            }
            "VOICE_STATE_UPDATE" => self.apply_voice_state_member(guild, data),
            "GUILD_MEMBERS_CHUNK" => {
                self.apply_list(guild, &data["members"]);
                // Asked for by id and not a member (any more): what was known of them is gone.
                for user in data["not_found"].as_array().into_iter().flatten() {
                    if let Some(user) = id(user) {
                        self.remove(guild, user);
                    }
                }
            }
            "GUILD_MEMBER_ADD" | "GUILD_MEMBER_UPDATE" => {
                self.apply_member(guild, data, None);
            }
            "GUILD_MEMBER_REMOVE" => {
                if let Some(user) = id(&data["user"]["id"]) {
                    self.remove(guild, user);
                }
            }
            "GUILD_DELETE" => self.drop_guild(guild),
            "MESSAGE_CREATE" if data["member"].is_object() => {
                self.apply_member(guild, &data["member"], Some(&data["author"]));
            }
            "TYPING_START" if data["member"].is_object() => {
                let member = &data["member"];
                if member["user"].is_object() {
                    self.apply_member(guild, member, None);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_revision_counts_changes_of_members_that_were_asked_for() {
        let mut store = GuildMembers::default();
        let message = |nick: &str| json!({"guild_id": "9", "author": {"id": "3", "username": "cy"}, "member": {"roles": [], "nick": nick}});
        // Nobody asked for the member: it arrives and changes unseen.
        store.dispatch("MESSAGE_CREATE", &message("a"));
        store.dispatch("MESSAGE_CREATE", &message("b"));
        assert_eq!(store.revision(), 0);
        // Asked for, the same member again changes nothing; another nick does.
        assert_eq!(store.get(9, 3).unwrap().nick.as_deref(), Some("b"));
        store.dispatch("MESSAGE_CREATE", &message("b"));
        assert_eq!(store.revision(), 0);
        store.dispatch("MESSAGE_CREATE", &message("c"));
        assert_eq!(store.revision(), 1);
        // A member asked for before it is known counts when it arrives.
        assert!(store.get(9, 4).is_none());
        store.dispatch(
            "MESSAGE_CREATE",
            &json!({"guild_id": "9", "author": {"id": "4", "username": "di"}, "member": {"roles": []}}),
        );
        assert_eq!(store.revision(), 2);
        // A whole list read asks for every member of that guild, and of no other.
        assert_eq!(store.of(8).len(), 0);
        store.dispatch(
            "MESSAGE_CREATE",
            &json!({"guild_id": "8", "author": {"id": "5", "username": "ed"}, "member": {"roles": []}}),
        );
        store.dispatch(
            "MESSAGE_CREATE",
            &json!({"guild_id": "7", "author": {"id": "5", "username": "ed"}, "member": {"roles": []}}),
        );
        assert_eq!(store.revision(), 3);
        // An evicted member is forgotten: back again, nobody has asked for it.
        let none = std::collections::HashSet::new();
        assert_eq!(store.prune_to(0, &none, |guild, _| guild != 9), 2);
        store.dispatch("MESSAGE_CREATE", &message("d"));
        assert_eq!(store.revision(), 3);
    }

    #[test]
    fn a_member_object_without_roles_keeps_the_known_roles() {
        let mut store = GuildMembers::default();
        store.dispatch(
            "GUILD_MEMBERS_CHUNK",
            &json!({"guild_id": "9", "members": [{"user": {"id": "1", "username": "ann"}, "roles": ["5"]}]}),
        );
        store.dispatch(
            "GUILD_MEMBER_LIST_UPDATE",
            &json!({"guild_id": "9", "ops": [{"op": "SYNC", "items": [{"member": {"user": {"id": "1", "username": "ann"}}}]}]}),
        );
        assert_eq!(store.of(9)[0].roles, vec![5]);
        store.dispatch(
            "GUILD_MEMBER_UPDATE",
            &json!({"guild_id": "9", "user": {"id": "1", "username": "ann"}, "roles": []}),
        );
        assert!(store.of(9)[0].roles.is_empty());
    }

    #[test]
    fn typing_start_ingests_embedded_member_in_large_guilds() {
        let mut store = GuildMembers::default();
        store.dispatch(
            "TYPING_START",
            &json!({
                "guild_id": "42",
                "channel_id": "99",
                "user_id": "7",
                "member": {
                    "user": {"id": "7", "username": "bob", "avatar": "avhash"},
                    "nick": "Bobby",
                    "avatar": "gavhash",
                    "roles": ["11"]
                }
            }),
        );
        let m = store.get(42, 7).expect("embedded typing member stored");
        assert_eq!(m.nick.as_deref(), Some("Bobby"));
        assert_eq!(m.avatar.as_deref(), Some("gavhash"));
        assert_eq!(m.roles, vec![11]);
    }

    #[test]
    fn a_kept_member_reads_back_and_a_not_found_one_is_dropped() {
        let mut store = GuildMembers::default();
        store.dispatch(
            "GUILD_MEMBERS_CHUNK",
            &json!({"guild_id": "9", "members": [
                {"user": {"id": "1", "username": "ann"}, "roles": ["5", "6"], "nick": "A", "avatar": "h", "pending": true},
            ]}),
        );
        let kept = store.get(9, 1).unwrap().clone();
        let mut fresh = GuildMembers::default();
        fresh.apply_member(9, &kept.to_cache_value(), None);
        let back = fresh.get(9, 1).unwrap();
        assert_eq!(
            (&back.nick, &back.avatar, &back.roles, back.pending),
            (&kept.nick, &kept.avatar, &kept.roles, kept.pending)
        );
        assert_eq!(back.user.id, 1);
        // Asked for again by id: the server no longer has them as a member.
        fresh.dispatch(
            "GUILD_MEMBERS_CHUNK",
            &json!({"guild_id": "9", "members": [], "not_found": ["1"]}),
        );
        assert!(fresh.get(9, 1).is_none());
    }

    #[test]
    fn a_chunk_adds_members_in_order_and_an_update_keeps_the_place() {
        let mut store = GuildMembers::default();
        store.dispatch(
            "GUILD_MEMBERS_CHUNK",
            &json!({"guild_id": "9", "members": [
                {"user": {"id": "1", "username": "ann"}, "roles": ["5"], "nick": "A"},
                {"user": {"id": "2", "username": "bob"}, "roles": []},
            ]}),
        );
        assert_eq!(store.of(9).len(), 2);
        assert_eq!(store.of(9)[0].roles, vec![5]);
        store.dispatch(
            "GUILD_MEMBER_UPDATE",
            &json!({"guild_id": "9", "user": {"id": "1", "username": "ann"}, "nick": "Z", "roles": []}),
        );
        assert_eq!(store.of(9)[0].nick.as_deref(), Some("Z"));
        store.dispatch(
            "GUILD_MEMBER_REMOVE",
            &json!({"guild_id": "9", "user": {"id": "1"}}),
        );
        assert_eq!(store.of(9).len(), 1);
    }

    #[test]
    fn the_join_date_survives_members_that_do_not_carry_it() {
        let mut store = GuildMembers::default();
        let user = json!({"id": "1", "username": "ann"});
        store.apply_member(
            9,
            &json!({"roles": [], "joined_at": "2026-11-05T10:00:00+00:00"}),
            Some(&user),
        );
        // A message's member object has no `joined_at`.
        store.apply_member(9, &json!({"roles": ["5"], "nick": "A"}), Some(&user));
        let member = store.get(9, 1).expect("the member is known");
        assert_eq!(
            member.joined_at.as_deref(),
            Some("2026-11-05T10:00:00+00:00")
        );
        assert_eq!(member.roles, vec![5]);
        // A later full object replaces it.
        store.apply_member(
            9,
            &json!({"roles": [], "joined_at": "2026-11-06T10:00:00+00:00"}),
            Some(&user),
        );
        assert_eq!(
            store
                .get(9, 1)
                .and_then(|member| member.joined_at.as_deref()),
            Some("2026-11-06T10:00:00+00:00")
        );
    }

    #[test]
    fn a_message_member_has_the_author_as_its_user() {
        let mut store = GuildMembers::default();
        store.dispatch(
            "MESSAGE_CREATE",
            &json!({"guild_id": "9", "author": {"id": "3", "username": "cy"}, "member": {"roles": ["7"]}}),
        );
        assert_eq!(store.get(9, 3).unwrap().roles, vec![7]);
    }

    #[test]
    fn guild_avatars_survive_partial_members_and_explicit_removal_restores_global() {
        let mut store = GuildMembers::default();
        let user = json!({"id":"3", "username":"cy", "avatar":"global"});
        store.apply_list_update(
            9,
            &json!({"ops":[{"op":"SYNC", "items":[
                {"member":{"user":user, "avatar":"server", "roles":[]}}
            ]}]}),
        );
        let member = store.get(9, 3).unwrap();
        assert_eq!(member.user.avatar.as_deref(), Some("global"));
        assert_eq!(
            member.avatar_url(9).as_deref(),
            Some("https://cdn.discordapp.com/guilds/9/users/3/avatars/server.webp?size=128")
        );
        store.dispatch(
            "MESSAGE_CREATE",
            &json!({
                "guild_id":"9", "author":user, "member":{"roles":[]}
            }),
        );
        assert_eq!(store.get(9, 3).unwrap().avatar.as_deref(), Some("server"));
        store.apply_member(10, &json!({"user":user, "avatar":"other"}), None);
        assert!(
            store
                .get(10, 3)
                .unwrap()
                .avatar_url(10)
                .unwrap()
                .contains("/10/users/3/avatars/other.")
        );
        store.dispatch(
            "GUILD_MEMBER_UPDATE",
            &json!({
                "guild_id":"9", "user":user, "avatar":null, "roles":[]
            }),
        );
        assert_eq!(store.get(9, 3).unwrap().avatar_url(9), None);
        assert_eq!(
            store.get(9, 3).unwrap().user.avatar.as_deref(),
            Some("global")
        );
        assert_eq!(store.get(10, 3).unwrap().avatar.as_deref(), Some("other"));
    }

    #[test]
    fn lazy_members_keep_global_and_guild_decorations_separate() {
        let mut store = GuildMembers::default();
        let user = json!({"id":"3", "username":"cy", "avatar_decoration_data":{"sku_id":"42"}});
        store.apply_list_update(
            9,
            &json!({"ops":[{"op":"INSERT", "item":{"member":{
                "user":user, "avatar_decoration_data":{"sku_id":"43"}
            }}}]}),
        );
        let member = store.get(9, 3).unwrap();
        assert_eq!(member.user.avatar_decoration.as_ref().unwrap().sku_id, 42);
        assert_eq!(member.avatar_decoration.as_ref().unwrap().sku_id, 43);
        store.apply_member(9, &json!({"roles":[]}), Some(&user));
        assert_eq!(
            store
                .get(9, 3)
                .unwrap()
                .avatar_decoration
                .as_ref()
                .unwrap()
                .sku_id,
            43
        );
        store.apply_list_update(
            9,
            &json!({"ops":[{"op":"UPDATE", "item":{"member":{
                "user":user, "avatar_decoration_data":null
            }}}]}),
        );
        let member = store.get(9, 3).unwrap();
        assert!(member.avatar_decoration.is_none());
        assert_eq!(member.user.avatar_decoration.as_ref().unwrap().sku_id, 42);
    }

    #[test]
    fn fifty_thousand_members_upsert_and_look_up_quickly_and_keep_order() {
        let mut store = GuildMembers::default();
        let start = std::time::Instant::now();
        for n in 1..=50_000u64 {
            let user = json!({"id": n.to_string(), "username": format!("u{n}")});
            store.apply_member(9, &json!({"roles": [], "nick": "a"}), Some(&user));
        }
        // A second pass updates in place; the order does not change.
        for n in (1..=50_000u64).rev() {
            let user = json!({"id": n.to_string(), "username": format!("u{n}")});
            store.apply_member(9, &json!({"roles": ["5"], "nick": "b"}), Some(&user));
            assert_eq!(store.get(9, n).unwrap().nick.as_deref(), Some("b"));
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(store.of(9).len(), 50_000);
        assert_eq!(store.of(9)[0].user.id, 1);
        assert_eq!(store.of(9)[49_999].user.id, 50_000);
    }

    #[test]
    fn removal_keeps_the_index_and_order_consistent() {
        let mut store = GuildMembers::default();
        for n in 1..=5u64 {
            let user = json!({"id": n.to_string(), "username": "u"});
            store.apply_member(9, &json!({"roles": []}), Some(&user));
        }
        store.remove(9, 2);
        store.remove(9, 99);
        let order: Vec<Id> = store.of(9).iter().map(|member| member.user.id).collect();
        assert_eq!(order, vec![1, 3, 4, 5]);
        for (at, user) in order.iter().enumerate() {
            assert_eq!(store.get(9, *user).unwrap(), &store.of(9)[at]);
        }
        assert!(store.get(9, 2).is_none());
        let again = json!({"id": "2", "username": "u"});
        store.apply_member(9, &json!({"roles": []}), Some(&again));
        assert_eq!(store.of(9).last().unwrap().user.id, 2);
        assert_eq!(store.get(9, 2).unwrap().user.id, 2);
        store.drop_guild(9);
        assert!(store.get(9, 1).is_none());
    }

    #[test]
    fn member_parses_and_preserves_premium_since() {
        let mut store = GuildMembers::default();
        let user = json!({"id": "77", "username": "booster"});
        store.apply_member(
            9,
            &json!({"roles": [], "premium_since": "2025-01-05T12:00:00Z"}),
            Some(&user),
        );
        assert_eq!(
            store.get(9, 77).unwrap().premium_since.as_deref(),
            Some("2025-01-05T12:00:00Z")
        );
        // Omitting `premium_since` preserves the existing timestamp; explicit null clears it.
        store.apply_member(9, &json!({"roles": ["1"], "nick": "Boosted"}), Some(&user));
        assert_eq!(
            store.get(9, 77).unwrap().premium_since.as_deref(),
            Some("2025-01-05T12:00:00Z")
        );
        store.apply_member(
            9,
            &json!({"roles": ["1"], "premium_since": serde_json::Value::Null}),
            Some(&user),
        );
        assert!(store.get(9, 77).unwrap().premium_since.is_none());
    }

    #[test]
    fn pruning_frees_spare_member_pages_only_in_inactive_guilds() {
        let mut store = GuildMembers::default();
        for guild in [10, 20] {
            for user in 1..=100_u64 {
                let u = json!({"id": user.to_string(), "username": format!("u{user}")});
                store.apply_member(guild, &json!({"roles": ["1"]}), Some(&u));
            }
        }
        let active = std::collections::HashSet::from([10]);
        let before = store.total_capacity();
        let live = store.guilds[&10].capacity();
        let old_index = store.index[&20].capacity();
        assert_eq!(store.prune_to(4, &active, |_, user| user <= 2), 196);
        assert_eq!(store.total_len(), 4);
        assert_eq!(store.guilds[&10].capacity(), live);
        assert!(store.total_capacity() < before);
        assert!(store.guilds[&20].capacity() <= 4);
        assert!(store.index[&20].capacity() < old_index);
        let u = json!({"id": "101", "username": "new"});
        store.apply_member(20, &json!({"roles": ["2"]}), Some(&u));
        for (pos, user) in [1, 2, 101].into_iter().enumerate() {
            assert_eq!(store.get(20, user), Some(&store.of(20)[pos]));
        }
    }

    #[test]
    fn prune_to_evicts_inactive_guilds_first_and_preserves_protected_members() {
        let mut store = GuildMembers::default();
        for user in 1..=6u64 {
            let u = json!({"id": user.to_string(), "username": format!("u{user}")});
            store.apply_member(10, &json!({"roles": ["1"]}), Some(&u));
        }
        for user in 101..=106u64 {
            let u = json!({"id": user.to_string(), "username": format!("u{user}")});
            store.apply_member(20, &json!({"roles": ["2"]}), Some(&u));
        }
        let active = std::collections::HashSet::from([10u64]);
        // Protect self (101) in inactive guild 20 and visible author (1) in active guild 10.
        let removed = store.prune_to(7, &active, |guild, user| {
            (guild == 20 && user == 101) || (guild == 10 && user == 1)
        });
        assert_eq!(removed, 5);
        assert_eq!(store.total_len(), 7);
        // All 5 unprotected members of inactive guild 20 were evicted before touching active guild 10.
        assert_eq!(store.of(20).len(), 1);
        assert!(store.get(20, 101).is_some());
        assert_eq!(store.of(10).len(), 6);
        for (pos, member) in store.of(10).iter().enumerate() {
            assert_eq!(store.get(10, member.user.id), Some(&store.of(10)[pos]));
        }

        // Pruning further evicts oldest unprotected members of active guild 10 while keeping protected ones.
        let removed = store.prune_to(3, &active, |guild, user| {
            (guild == 20 && user == 101) || (guild == 10 && user == 1)
        });
        assert_eq!(removed, 4);
        assert_eq!(store.total_len(), 3);
        assert!(store.get(20, 101).is_some());
        assert!(store.get(10, 1).is_some());
        assert!(store.get(10, 6).is_some());
    }
}
