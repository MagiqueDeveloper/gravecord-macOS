//! PresenceStore activity ordering and guild-scoped snapshots (modules 290863/342312).

use crate::Id;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default)]
pub struct Presence {
    pub status: String,
    pub activities: Vec<Value>,
    pub clients: Value,
    revision: u64,
}

#[derive(Default)]
pub struct PresenceStore {
    entries: HashMap<(Option<Id>, Id), Presence>,
    /// User to the scopes (a guild, or `None` for the friend list) holding an entry for them, so a lookup by user
    /// does not scan every entry.
    by_user: HashMap<Id, Vec<Option<Id>>>,
    guild_order: Vec<Option<Id>>,
    revision: u64,
    /// The signed-in account: 290863 ignores presence updates for it (its own status comes from the settings).
    me: Option<Id>,
    /// The account's own presence from `SelfPresenceStore` (module 894768): 290863 ignores the server's updates
    /// for it and takes this one through `setCurrentUserOnConnectionOpen`.
    own: Option<Presence>,
    /// Everyone whose presence was ever asked for. A presence of anyone else changes nothing on screen, so its update
    /// needs no redraw (`Stores::unseen_by_views`). It only grows: a view that read someone once may show them again.
    asked: std::sync::Mutex<HashSet<Id>>,
    /// Set once everyone's presence was read at once (`all`): from then on every update may show.
    asked_all: std::sync::atomic::AtomicBool,
}

fn id(value: &Value) -> Option<Id> {
    value
        .as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| value.as_u64())
}

fn priority(activity: &Value) -> u8 {
    match activity["type"].as_u64() {
        Some(4) => 4,
        Some(5) => 3,
        Some(1) => 2,
        Some(0) => 1,
        _ => 0,
    }
}

fn rich(activity: &Value) -> bool {
    activity["type"] != 4
        && [
            &activity["details"],
            &activity["state"],
            &activity["party"],
            &activity["secrets"],
            &activity["assets"]["large_image"],
            &activity["assets"]["small_text"],
        ]
        .iter()
        .any(|value| !value.is_null())
}

impl PresenceStore {
    /// Tells the store whose presence to ignore (`_.default.getId()` in 290863's `v` and `P`).
    pub fn set_current_user(&mut self, me: Option<Id>) {
        self.me = me;
        self.own = None;
    }

    /// Sets the account's own status and activities (what its presence update carries).
    pub fn set_own(&mut self, status: &str, activities: Vec<Value>) {
        self.revision += 1;
        self.own = Some(Presence {
            status: status.to_owned(),
            activities,
            clients: Value::Null,
            revision: self.revision,
        });
    }

    pub fn get(&self, user: Id, guild: Option<Id>) -> Option<&Presence> {
        self.mark_asked(user);
        if self.me == Some(user)
            && let Some(own) = &self.own
        {
            return Some(own);
        }
        if let Some(guild) = guild {
            return self.entries.get(&(Some(guild), user));
        }
        self.by_user
            .get(&user)?
            .iter()
            .filter_map(|scope| self.entries.get(&(*scope, user)))
            .max_by_key(|presence| (presence.revision, presence.activities.len()))
    }

    /// Remembers that a view asked for `user`'s presence, found or not.
    pub fn mark_asked(&self, user: Id) {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(user);
    }

    /// Whether anything ever asked for `user`'s presence.
    pub fn was_asked(&self, user: Id) -> bool {
        self.asked_all.load(std::sync::atomic::Ordering::Relaxed)
            || self
                .asked
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&user)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_user(&self, user: Id) -> bool {
        self.by_user.contains_key(&user)
    }

    pub fn latest_revision(&self, user: Id) -> u64 {
        self.by_user
            .get(&user)
            .into_iter()
            .flatten()
            .filter_map(|scope| self.entries.get(&(*scope, user)))
            .map(|presence| presence.revision)
            .max()
            .unwrap_or(0)
    }

    /// Returns `user`'s latest Spotify activity across all non-offline scopes (preferring a scope
    /// carrying a `spotify:` party activity so per-guild `activity_restricted_guild_ids` updates
    /// never mask an active session). If the unrestricted friend scope (`None`) was updated more
    /// recently than every guild scope carrying Spotify and has no Spotify activity, returns `None`
    /// so a genuine host pause is not masked by a stale unsubscribed guild entry.
    pub fn spotify_activity_merged(&self, user: Id) -> Option<(Option<Id>, &Value)> {
        self.mark_asked(user);
        fn find_spotify(presence: &Presence) -> Option<&Value> {
            presence.activities.iter().find(|activity| {
                activity["party"]["id"]
                    .as_str()
                    .is_some_and(|party| party.starts_with("spotify:"))
            })
        }
        if self.me == Some(user)
            && let Some(own) = &self.own
        {
            return find_spotify(own).map(|activity| (None, activity));
        }
        let scopes = self.by_user.get(&user)?;
        let friend = self
            .entries
            .get(&(None, user))
            .filter(|presence| !Self::offline(&presence.status));
        let best_guild = scopes
            .iter()
            .filter_map(|scope| {
                let gid = (*scope)?;
                Some((gid, self.entries.get(&(*scope, user))?))
            })
            .filter(|(_, presence)| !Self::offline(&presence.status))
            .filter_map(|(gid, presence)| {
                find_spotify(presence).map(|activity| (presence.revision, Some(gid), activity))
            })
            .max_by_key(|(rev, _, _)| *rev);
        if let Some(friend) = friend {
            if let Some(activity) = find_spotify(friend) {
                return match best_guild {
                    Some((guild_rev, guild_scope, guild_act)) if guild_rev > friend.revision => {
                        Some((guild_scope, guild_act))
                    }
                    _ => Some((None, activity)),
                };
            }
            if let Some((guild_rev, guild_scope, guild_act)) = best_guild {
                return (guild_rev > friend.revision).then_some((guild_scope, guild_act));
            }
            return None;
        }
        best_guild.map(|(_, scope, activity)| (scope, activity))
    }

    /// Whether every known presence scope for `user` is offline/invisible (or absent).
    pub fn is_user_offline(&self, user: Id) -> bool {
        if self.me == Some(user)
            && let Some(own) = &self.own
        {
            return Self::offline(&own.status);
        }
        let Some(scopes) = self.by_user.get(&user) else {
            return true;
        };
        scopes.iter().all(|scope| {
            self.entries
                .get(&(*scope, user))
                .is_none_or(|presence| Self::offline(&presence.status))
        })
    }

    /// Every guild scope currently holding a presence entry for `user`.
    pub fn user_scopes(&self, user: Id) -> Vec<Id> {
        self.by_user
            .get(&user)
            .into_iter()
            .flatten()
            .filter_map(|scope| *scope)
            .collect()
    }

    /// Deduplicated user IDs currently advertising a non-offline activity matching `party_id`.
    /// Does not mark `asked_all`, preserving view-driven redraw filtering.
    pub fn party_members(&self, party_id: &str) -> Vec<Id> {
        let mut members = Vec::new();
        let has_party = |presence: &Presence| {
            !Self::offline(&presence.status)
                && presence
                    .activities
                    .iter()
                    .any(|activity| activity["party"]["id"].as_str() == Some(party_id))
        };
        if let (Some(me), Some(own)) = (self.me, self.own.as_ref())
            && has_party(own)
        {
            members.push(me);
        }
        for (&(_, user), presence) in &self.entries {
            if self.me == Some(user) && self.own.is_some() {
                continue;
            }
            if has_party(presence) && !members.contains(&user) {
                members.push(user);
            }
        }
        members.sort_unstable();
        members
    }

    #[cfg(test)]
    pub fn asked_len(&self) -> usize {
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Evicts oldest unprotected guild-scoped presence entries down to `max_entries` (non-active guilds first),
    /// keeping friend-scope (`None`), the signed-in account, and `protected_users`. Also bounds `asked` to
    /// prevent unbounded multi-day growth without dropping any protected user or retained presence user.
    pub fn prune_to(
        &mut self,
        max_entries: usize,
        active_guilds: &HashSet<Id>,
        protected_users: &HashSet<Id>,
    ) -> usize {
        let mut removed = 0;
        if self.entries.len() > max_entries {
            let excess = self.entries.len() - max_entries;
            let mut candidates: Vec<(bool, u64, Id, Id)> = self
                .entries
                .iter()
                .filter_map(|(&(scope, user), presence)| {
                    let guild = scope?;
                    if self.me == Some(user) || protected_users.contains(&user) {
                        return None;
                    }
                    Some((active_guilds.contains(&guild), presence.revision, guild, user))
                })
                .collect();
            candidates.sort_unstable();
            for (_, _, guild, user) in candidates.into_iter().take(excess) {
                self.remove_entry(Some(guild), user);
                removed += 1;
            }
        }
        crate::shrink_map_if_sparse(&mut self.entries);
        crate::shrink_map_if_sparse(&mut self.by_user);

        let mut asked = self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if asked.len() > max_entries {
            let me = self.me;
            let by_user = &self.by_user;
            asked.retain(|user| {
                me == Some(*user) || protected_users.contains(user) || by_user.contains_key(user)
            });
            crate::shrink_set_if_sparse(&mut asked);
        }
        removed
    }

    fn remove_entry(&mut self, scope: Option<Id>, user: Id) {
        if self.entries.remove(&(scope, user)).is_some()
            && let Some(scopes) = self.by_user.get_mut(&user)
        {
            scopes.retain(|known| *known != scope);
            if scopes.is_empty() {
                self.by_user.remove(&user);
            }
        }
    }

    fn rebuild_index(&mut self) {
        self.by_user.clear();
        for (scope, user) in self.entries.keys() {
            self.by_user.entry(*user).or_default().push(*scope);
        }
    }

    fn offline(status: &str) -> bool {
        status == "offline" || status == "invisible"
    }

    /// 290863 `y`: once every entry of a user is offline (no hidden activities are kept here), the user is dropped.
    fn prune(&mut self, user: Id) {
        let all_offline = self.by_user.get(&user).is_some_and(|scopes| {
            scopes.iter().all(|scope| {
                self.entries
                    .get(&(*scope, user))
                    .is_none_or(|presence| Self::offline(&presence.status))
            })
        });
        if all_offline && let Some(scopes) = self.by_user.remove(&user) {
            for scope in scopes {
                self.entries.remove(&(scope, user));
            }
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &Presence> {
        self.asked_all
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.entries.values()
    }

    /// 290863: web sessions do not suppress the mobile indicator; online desktop or VR sessions do.
    pub fn is_mobile_online(&self, user: Id) -> bool {
        self.get(user, None).is_some_and(|presence| {
            presence.clients["mobile"] == "online"
                && presence.clients["desktop"] != "online"
                && presence.clients["vr"] != "online"
        })
    }

    fn update(&mut self, guild: Option<Id>, user: Option<Id>, data: &Value) {
        let Some(user) = user
            .or_else(|| id(&data["user_id"]))
            .or_else(|| id(&data["user"]["id"]))
        else {
            return;
        };
        // 290863 drops the current user's own updates because its getters answer for that user from
        // SelfPresenceStore. There is no such store here, so the server's word is what the account's own row shows.
        let known = self.entries.contains_key(&(guild, user));
        // 290863 `v`: an offline update for someone with no entry creates nothing.
        if !known && data["status"].as_str().is_some_and(Self::offline) {
            return;
        }
        self.revision += 1;
        if !known {
            self.by_user.entry(user).or_default().push(guild);
        }
        let presence = self.entries.entry((guild, user)).or_default();
        presence.revision = self.revision;
        if let Some(status) = data["status"].as_str() {
            presence.status = status.to_owned();
        }
        if let Some(activities) = data.get("activities") {
            presence.activities = activities.as_array().cloned().unwrap_or_default();
            presence.activities.sort_by(|a, b| {
                priority(b)
                    .cmp(&priority(a))
                    .then_with(|| rich(b).cmp(&rich(a)))
                    .then_with(|| {
                        crate::id(&b["created_at"])
                            .unwrap_or(0)
                            .cmp(&crate::id(&a["created_at"]).unwrap_or(0))
                    })
            });
        }
        if let Some(clients) = data.get("client_status") {
            presence.clients = clients.clone();
        }
        if Self::offline(&presence.status) {
            presence.activities.clear();
            presence.clients = Value::Null;
            self.prune(user);
        }
    }

    pub fn dispatch(&mut self, event: &str, data: &Value) {
        let guild = id(&data["guild_id"]);
        match event {
            "READY" | "READY_SUPPLEMENTAL" => {
                if event == "READY" {
                    self.entries.clear();
                    self.by_user.clear();
                    self.guild_order = data["guilds"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|g| id(&g["id"]))
                        .collect();
                }
                for presence in data["merged_presences"]["friends"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    self.update(None, None, presence);
                }
                for (index, presences) in data["merged_presences"]["guilds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    if let Some(guild) = data["guilds"]
                        .get(index)
                        .and_then(|g| id(&g["id"]))
                        .or_else(|| self.guild_order.get(index).copied().flatten())
                    {
                        for presence in presences.as_array().into_iter().flatten() {
                            self.update(Some(guild), None, presence);
                        }
                    }
                }
                for guild in data["guilds"].as_array().into_iter().flatten() {
                    for presence in guild["presences"].as_array().into_iter().flatten() {
                        self.update(id(&guild["id"]), None, presence);
                    }
                }
            }
            "PRESENCE_UPDATE" => self.update(guild, None, data),
            // 290863 `PRESENCES_REPLACE`: the friend scope (`ME`) is emptied (`U`), then every presence of the
            // payload (the gateway sends the array itself) is stored in it.
            "PRESENCES_REPLACE" => {
                self.entries.retain(|(scope, _), _| scope.is_some());
                self.rebuild_index();
                let list = data.as_array().or_else(|| data["presences"].as_array());
                for presence in list.into_iter().flatten() {
                    if presence["user"].is_object() {
                        self.update(None, None, presence);
                    }
                }
            }
            "GUILD_CREATE" | "GUILD_MEMBERS_CHUNK" => {
                let guild = guild.or_else(|| id(&data["id"]));
                for presence in data["presences"].as_array().into_iter().flatten() {
                    self.update(guild, None, presence);
                }
            }
            "GUILD_MEMBER_LIST_UPDATE" => {
                for op in data["ops"].as_array().into_iter().flatten() {
                    let items: &[Value] = match op["op"].as_str() {
                        Some("SYNC") => op["items"].as_array().map_or(&[], Vec::as_slice),
                        Some("INSERT" | "UPDATE") => std::slice::from_ref(&op["item"]),
                        _ => &[],
                    };
                    for item in items {
                        let member = &item["member"];
                        if let Some(presence) = member.get("presence") {
                            self.update(guild, id(&member["user"]["id"]), presence);
                        }
                    }
                }
            }
            "GUILD_DELETE" => {
                let deleted = id(&data["id"]);
                self.entries.retain(|(guild, _), _| *guild != deleted);
                self.rebuild_index();
            }
            "GUILD_MEMBER_REMOVE" => {
                if let (Some(guild), Some(user)) = (guild, id(&data["user"]["id"]))
                    && self.me != Some(user)
                {
                    self.remove_entry(Some(guild), user);
                }
            }
            _ => {}
        }
    }
}

impl Presence {
    pub fn custom(&self) -> Option<&Value> {
        self.activities.iter().find(|a| {
            a["type"] == 4
                && (a["state"].as_str().is_some_and(|s| !s.trim().is_empty())
                    || a["emoji"].is_object())
        })
    }

    pub fn visible_activities(&self) -> Vec<&Value> {
        let mut activities: Vec<&Value> = Vec::new();
        for activity in &self.activities {
            if matches!(activity["type"].as_u64(), Some(4 | 6)) {
                continue;
            }
            if activity["type"] == 0 && activities.iter().any(|a| a["type"] == 0) {
                continue;
            }
            if activities.iter().any(|known| {
                (!known["application_id"].is_null()
                    && known["application_id"] == activity["application_id"])
                    || (!known["name"].is_null() && known["name"] == activity["name"])
            }) {
                continue;
            }
            activities.push(activity);
        }
        activities
    }
}

/// Compact activity text, including Spotify artists and the application's requested display field.
pub fn activity_text(activity: &Value) -> Option<String> {
    let field = |key| activity[key].as_str().filter(|s| !s.is_empty());
    let name = field("name");
    if activity["type"] == 2
        && name == Some("Spotify")
        && let Some(state) = field("state")
    {
        return Some(state.replace("; ", ", "));
    }
    let fallback = if activity["type"] == 1 {
        field("details").or(name)
    } else {
        name
    };
    let text = match activity["status_display_type"].as_u64() {
        Some(0) => name.or(fallback),
        Some(1) => field("state").or(fallback),
        Some(2) => field("details").or(fallback),
        _ => fallback,
    };
    text.map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mobile_indicator_uses_latest_clients_and_excludes_online_desktop_or_vr() {
        let mut store = PresenceStore::default();
        assert!(!store.is_mobile_online(2));
        for (clients, expected) in [
            (json!({"mobile":"online"}), true),
            (json!({"mobile":"online","web":"online"}), true),
            (json!({"mobile":"online","desktop":"idle"}), true),
            (json!({"mobile":"online","desktop":"online"}), false),
            (json!({"mobile":"online","vr":"online"}), false),
            (json!({"mobile":"idle"}), false),
            (json!({}), false),
        ] {
            store.dispatch(
                "PRESENCE_UPDATE",
                &json!({"guild_id":"1","user_id":"2","status":"online","client_status":clients}),
            );
            assert_eq!(store.is_mobile_online(2), expected, "{clients}");
        }
        store.dispatch("PRESENCE_UPDATE", &json!({"guild_id":"3","user_id":"2","status":"online","client_status":{"mobile":"online"}}));
        assert!(store.is_mobile_online(2));
        store.dispatch(
            "PRESENCE_UPDATE",
            &json!({"guild_id":"3","user_id":"2","status":"offline"}),
        );
        assert!(!store.is_mobile_online(2));
        store.dispatch("READY", &json!({"guilds":[]}));
        assert!(!store.is_mobile_online(2));
    }

    #[test]
    fn presences_replace_swaps_the_friend_scope_and_leaves_guild_scopes() {
        let mut store = PresenceStore::default();
        store.dispatch(
            "PRESENCE_UPDATE",
            &json!({"user":{"id":"2"},"status":"online"}),
        );
        store.dispatch(
            "PRESENCE_UPDATE",
            &json!({"user":{"id":"3"},"status":"idle"}),
        );
        store.dispatch(
            "PRESENCE_UPDATE",
            &json!({"guild_id":"9","user":{"id":"4"},"status":"dnd"}),
        );
        // The gateway payload is the array of presences itself.
        store.dispatch(
            "PRESENCES_REPLACE",
            &json!([{"user":{"id":"3"},"status":"dnd","client_status":{"web":"dnd"},"activities":[{"type":0,"name":"Game"}]},
                    {"user":{"id":"5"},"status":"online","activities":[]}]),
        );
        assert!(store.get(2, None).is_none());
        assert_eq!(store.get(3, None).unwrap().status, "dnd");
        assert_eq!(store.get(5, None).unwrap().status, "online");
        assert_eq!(store.get(4, Some(9)).unwrap().status, "dnd");
        // The same payload under a `presences` key (the dispatched action) is read alike.
        store.dispatch("PRESENCES_REPLACE", &json!({"presences": []}));
        assert!(store.get(3, None).is_none());
        assert_eq!(store.get(4, Some(9)).unwrap().status, "dnd");
    }

    #[test]
    fn member_sync_update_and_offline_keep_activity_lifecycle() {
        let mut stores = crate::Stores::default();
        stores.dispatch("GUILD_MEMBER_LIST_UPDATE", &json!({"guild_id":"1", "ops":[{"op":"SYNC","range":[0,0],"items":[{"member":{"user":{"id":"2"},"presence":{"status":"online","activities":[{"type":0,"name":"Game"}]}}}]}]}));
        assert_eq!(
            activity_text(&stores.presence.get(2, Some(1)).unwrap().activities[0]),
            Some("Game".into())
        );
        stores.dispatch(
            "PRESENCE_UPDATE",
            &json!({"guild_id":"1","user":{"id":"2"},"status":"idle"}),
        );
        assert_eq!(stores.presence.get(2, Some(1)).unwrap().activities.len(), 1);
        stores.dispatch(
            "PRESENCE_UPDATE",
            &json!({"guild_id":"1","user":{"id":"2"},"activities":[]}),
        );
        assert!(
            stores
                .presence
                .get(2, Some(1))
                .unwrap()
                .activities
                .is_empty()
        );
        stores.dispatch("PRESENCE_UPDATE", &json!({"guild_id":"1","user":{"id":"2"},"status":"offline","activities":[{"type":0,"name":"stale"}]}));
        // 290863 `y`: a user whose entries are all offline is dropped, so nothing stale remains.
        assert!(
            stores
                .presence
                .get(2, Some(1))
                .is_none_or(|presence| presence.activities.is_empty())
        );
    }

    #[test]
    fn supplemental_guild_and_friend_presences_are_scoped_and_reset() {
        let mut store = PresenceStore::default();
        store.dispatch("READY", &json!({"guilds":[{"id":"9"},{"id":"10"}]}));
        store.dispatch("READY_SUPPLEMENTAL", &json!({"merged_presences":{"friends":[{"user_id":"2","status":"online","activities":[{"type":2,"name":"Spotify","state":"A; B"}]}],"guilds":[[],[{"user_id":"2","status":"dnd","activities":[{"type":0,"name":"Game"}]}]]}}));
        assert_eq!(store.get(2, Some(10)).unwrap().status, "dnd");
        assert_eq!(
            activity_text(&store.entries[&(None, 2)].activities[0]),
            Some("A, B".into())
        );
        store.dispatch("READY", &json!({"guilds":[]}));
        assert!(store.get(2, None).is_none());
    }

    #[test]
    fn activity_order_deduplication_and_display_fields_follow_source() {
        let mut store = PresenceStore::default();
        store.dispatch("PRESENCE_UPDATE", &json!({"user_id":"2","status":"online","activities":[
            {"type":2,"name":"Spotify"}, {"type":0,"name":"Game","application_id":"3"},
            {"type":0,"name":"Rich game","application_id":"3","state":"Level","status_display_type":1},
            {"type":4,"name":"Custom Status","state":"hello","emoji":{"name":"❤️"}}
        ]}));
        let presence = store.get(2, None).unwrap();
        assert_eq!(presence.custom().unwrap()["state"], "hello");
        let activities = presence.visible_activities();
        assert_eq!(activities.len(), 2);
        assert_eq!(activity_text(activities[0]), Some("Level".into()));
        assert_eq!(activities[1]["name"], "Spotify");
    }

    fn real(user: &str, guild: &str, status: &str, clients: Value, activities: Value) -> Value {
        json!({"user":{"id":user,"username":"u","discriminator":"0","avatar":null},
            "guild_id":guild,"status":status,"client_status":clients,"activities":activities})
    }

    #[test]
    fn realistic_updates_prune_offline_users_and_keep_the_current_user() {
        let mut store = PresenceStore::default();
        store.set_current_user(Some(1));
        store.dispatch(
            "PRESENCE_UPDATE",
            &real("1", "10", "dnd", json!({"desktop":"dnd"}), json!([])),
        );
        assert_eq!(store.get(1, None).unwrap().status, "dnd");
        // An offline update for someone never seen creates nothing.
        store.dispatch(
            "PRESENCE_UPDATE",
            &real("2", "10", "offline", json!({}), json!([])),
        );
        assert!(store.get(2, None).is_none());
        for guild in ["10", "11"] {
            store.dispatch("PRESENCE_UPDATE", &real("2", guild, "online", json!({"desktop":"online"}),
                json!([{"type":0,"name":"Game","application_id":"3","created_at":1762650000000u64}])));
        }
        assert_eq!(store.get(2, None).unwrap().status, "online");
        store.dispatch(
            "PRESENCE_UPDATE",
            &real("2", "10", "offline", json!({}), json!([])),
        );
        assert_eq!(store.get(2, Some(11)).unwrap().status, "online");
        store.dispatch(
            "PRESENCE_UPDATE",
            &real("2", "11", "offline", json!({}), json!([])),
        );
        assert!(store.get(2, None).is_none());
        assert!(store.get(2, Some(10)).is_none());
        assert_eq!(store.all().count(), 1);
    }

    #[test]
    fn member_removal_and_guild_delete_drop_entries_and_keep_the_user_index_correct() {
        let mut store = PresenceStore::default();
        for guild in ["10", "11"] {
            store.dispatch(
                "PRESENCE_UPDATE",
                &real("2", guild, "idle", json!({"web":"idle"}), json!([])),
            );
        }
        store.dispatch(
            "GUILD_MEMBER_REMOVE",
            &json!({"guild_id":"10","user":{"id":"2","username":"u"}}),
        );
        assert!(store.get(2, Some(10)).is_none());
        assert_eq!(store.get(2, None).unwrap().status, "idle");
        store.dispatch("GUILD_DELETE", &json!({"id":"11"}));
        assert!(store.get(2, None).is_none());
    }

    #[test]
    fn lookups_by_user_do_not_scan_every_entry() {
        let mut store = PresenceStore::default();
        for user in 100..20_100u64 {
            store.dispatch(
                "PRESENCE_UPDATE",
                &json!({"guild_id":"10","user":{"id":user.to_string()},
                "status":"online","client_status":{"desktop":"online"},"activities":[]}),
            );
        }
        let start = std::time::Instant::now();
        for user in 100..20_100u64 {
            assert!(store.get(user, None).is_some());
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn prune_to_bounds_entries_and_asked_while_keeping_friends_and_protected_users() {
        let mut store = PresenceStore::default();
        store.set_current_user(Some(1));
        store.dispatch(
            "PRESENCE_UPDATE",
            &json!({"user":{"id":"2"},"status":"online"}),
        );
        for user in 10..60u64 {
            store.dispatch(
                "PRESENCE_UPDATE",
                &real(&user.to_string(), "100", "online", json!({}), json!([])),
            );
            store.mark_asked(user);
        }
        for user in 60..70u64 {
            store.dispatch(
                "PRESENCE_UPDATE",
                &real(&user.to_string(), "200", "online", json!({}), json!([])),
            );
            store.mark_asked(user);
        }
        // Offline user still visible on screen.
        store.mark_asked(999);
        // Long-gone offline users no longer protected.
        for ghost in 1000..1500u64 {
            store.mark_asked(ghost);
        }

        let active = HashSet::from([200u64]);
        let protected = HashSet::from([10u64, 999u64]);
        let removed = store.prune_to(15, &active, &protected);
        assert!(removed > 0);
        assert_eq!(store.len(), 15);
        assert!(store.get(2, None).is_some(), "friend scope stays");
        assert!(store.get(10, Some(100)).is_some(), "protected user stays");
        // All 10 active guild (200) entries stay before any inactive guild (100) entry.
        for user in 60..70u64 {
            assert!(store.get(user, Some(200)).is_some());
        }
        // `asked` dropped unreferenced ghosts while retaining protected offline user 999.
        assert!(store.was_asked(999));
        assert!(!store.was_asked(1200));
        assert!(store.asked_len() <= 20);
    }
}
