//! PresenceStore activity ordering and guild-scoped snapshots (modules 290863/342312).

use crate::Id;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Keep inactive guild activity lists compact until a reader actually needs
/// details. Status and revision queries never have to reconstruct JSON trees.
#[derive(Clone, Debug)]
pub struct Activities(ActivityData);

type LoadActivities = Box<dyn FnOnce() -> Vec<Value> + Send + Sync>;
#[derive(Clone, Debug)]
enum ActivityData {
    Ready(Vec<Value>),
    Saved(std::sync::Arc<SavedActivities>),
}

#[derive(Debug)]
struct SavedActivities {
    items: std::sync::LazyLock<Vec<Value>, LoadActivities>,
    count: usize,
    bytes: usize,
    party: Option<Box<str>>,
    /// `Activities::has_line`, asked of every row of a member list at each of its frames.
    line: bool,
}

impl Default for Activities {
    fn default() -> Self {
        Self(ActivityData::Ready(Vec::new()))
    }
}

impl std::ops::Deref for Activities {
    type Target = [Value];
    fn deref(&self) -> &Self::Target {
        match &self.0 {
            ActivityData::Ready(values) => values,
            ActivityData::Saved(saved) => &saved.items,
        }
    }
}
impl<'a> IntoIterator for &'a Activities {
    type Item = &'a Value;
    type IntoIter = std::slice::Iter<'a, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl Activities {
    pub fn as_slice(&self) -> &[Value] {
        self
    }
    pub fn len(&self) -> usize {
        match &self.0 {
            ActivityData::Ready(values) => values.len(),
            ActivityData::Saved(saved) => saved.count,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Whether a line under the name shows any of these: a custom status with something in it, or an activity that
    /// `Presence::visible_activities` lists. Does not decode them.
    pub fn has_line(&self) -> bool {
        match &self.0 {
            ActivityData::Ready(values) => values.iter().any(has_line),
            ActivityData::Saved(saved) => saved.line,
        }
    }
    fn may_have_party(&self, matches: impl FnOnce(&str) -> bool) -> bool {
        match &self.0 {
            ActivityData::Ready(_) => true,
            ActivityData::Saved(saved) => saved.party.as_deref().is_some_and(matches),
        }
    }

    fn saved_bytes(&self) -> usize {
        match &self.0 {
            ActivityData::Saved(saved) if std::sync::LazyLock::get(&saved.items).is_none() => {
                saved.bytes
            }
            _ => 0,
        }
    }

    fn pack(&mut self) {
        if self.saved_bytes() > 0 {
            return;
        }
        let list: Vec<&Value> = self.iter().collect();
        if let Some(saved) = SavedActivities::of(&list) {
            self.0 = ActivityData::Saved(std::sync::Arc::new(saved));
        }
    }

    /// The activities as they arrive: encoded until something reads them, as most of the people in a member list are
    /// never on screen. A list that does not encode is copied.
    fn arrived(list: &[&Value]) -> Self {
        Self(match SavedActivities::of(list) {
            Some(saved) => ActivityData::Saved(std::sync::Arc::new(saved)),
            None => ActivityData::Ready(list.iter().copied().cloned().collect()),
        })
    }
}

/// `Activities::has_line` of one activity.
fn has_line(activity: &Value) -> bool {
    match activity["type"].as_u64() {
        Some(4) => is_custom(activity),
        kind => kind != Some(6),
    }
}

/// A custom status with a text or an emoji.
fn is_custom(activity: &Value) -> bool {
    activity["type"] == 4
        && (activity["state"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
            || activity["emoji"].is_object())
}

impl SavedActivities {
    /// `None` for an empty list and for one that would not come back as it was.
    fn of(list: &[&Value]) -> Option<Self> {
        // Integer timestamps, IDs, booleans and strings round-trip exactly.
        // Leave floating-point payloads and unusually deeply nested data alone.
        fn packable(value: &Value, depth: u8) -> bool {
            if depth > 48 {
                return false;
            }
            match value {
                Value::Number(v) => !v.is_f64(),
                Value::Array(v) => v.iter().all(|x| packable(x, depth + 1)),
                Value::Object(v) => v.values().all(|x| packable(x, depth + 1)),
                _ => true,
            }
        }
        if list.is_empty()
            || !list
                .iter()
                .all(|value| value.is_object() && packable(value, 0))
        {
            return None;
        }
        let mut parties = list
            .iter()
            .filter_map(|activity| activity["party"]["id"].as_str());
        let party = parties.next();
        if parties.next().is_some() {
            return None;
        }
        let party = party.map(Box::<str>::from);
        let encoded = serde_json::to_vec(list).ok()?.into_boxed_slice();
        let count = list.len();
        let bytes = encoded.len() + party.as_deref().map_or(0, str::len);
        // LazyLock consumes the closure, releasing the bytes as soon as the
        // original list has been reconstituted. It is never a second cache.
        let load: LoadActivities = Box::new(move || {
            serde_json::from_slice(&encoded).expect("bounded activity list encoded in memory")
        });
        Some(Self {
            items: std::sync::LazyLock::new(load),
            count,
            bytes,
            party,
            line: list.iter().any(|activity| has_line(activity)),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Presence {
    pub status: String,
    pub activities: Activities,
    pub clients: Clients,
    revision: u64,
    /// When Discord handled the change this copy tells of (`processed_at_timestamp`), 0 while no copy said.
    processed_at: u64,
}

/// The clients a presence lists (`desktop`, `mobile`, ...) in `client_status`.
const CLIENTS: [&str; 5] = ["desktop", "mobile", "web", "embedded", "vr"];
/// The statuses a client can have there.
const CLIENT_STATUSES: [&str; 5] = ["online", "idle", "dnd", "offline", "invisible"];

/// A presence's `client_status`: each client of the person and its status, in the order the server listed them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clients(ClientList);

#[derive(Clone, Debug, Default, PartialEq)]
enum ClientList {
    /// No list was sent.
    #[default]
    Unset,
    /// Clients and statuses this module knows, a byte each (the client's place in `CLIENTS` in the high half, the
    /// status's place in `CLIENT_STATUSES` in the low half), and how many there are.
    Known([u8; CLIENTS.len()], u8),
    /// Anything else, as it was sent.
    Other(Box<Value>),
}

impl Clients {
    pub fn from_value(value: &Value) -> Self {
        let Some(fields) = value.as_object() else {
            return Self(if value.is_null() {
                ClientList::Unset
            } else {
                ClientList::Other(Box::new(value.clone()))
            });
        };
        let mut known = [0u8; CLIENTS.len()];
        let mut count = 0;
        for (client, status) in fields {
            let packed = CLIENTS.iter().position(|name| name == client).zip(
                status
                    .as_str()
                    .and_then(|status| CLIENT_STATUSES.iter().position(|name| *name == status)),
            );
            match packed {
                Some((client, status)) if count < known.len() => {
                    known[count] = ((client as u8) << 4) | status as u8;
                    count += 1;
                }
                _ => return Self(ClientList::Other(Box::new(value.clone()))),
            }
        }
        Self(ClientList::Known(known, count as u8))
    }

    /// The status of `client`, when the list has it with a status.
    pub fn get(&self, client: &str) -> Option<&str> {
        match &self.0 {
            ClientList::Unset => None,
            ClientList::Known(..) => self
                .statuses()
                .into_iter()
                .find_map(|(name, status)| (name == client).then_some(status)),
            ClientList::Other(value) => value[client].as_str(),
        }
    }

    /// Whether the list has `client` at all.
    pub fn has(&self, client: &str) -> bool {
        match &self.0 {
            ClientList::Other(value) => !value[client].is_null(),
            _ => self.get(client).is_some(),
        }
    }

    /// Every client with a status, in the order listed.
    pub fn statuses(&self) -> Vec<(&str, &str)> {
        match &self.0 {
            ClientList::Unset => Vec::new(),
            ClientList::Known(known, count) => known[..usize::from(*count)]
                .iter()
                .map(|packed| {
                    (
                        CLIENTS[usize::from(packed >> 4)],
                        CLIENT_STATUSES[usize::from(packed & 15)],
                    )
                })
                .collect(),
            ClientList::Other(value) => value
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(client, status)| Some((client.as_str(), status.as_str()?)))
                .collect(),
        }
    }

    /// The list as the gateway sends it.
    pub fn to_value(&self) -> Value {
        match &self.0 {
            ClientList::Unset => Value::Null,
            ClientList::Known(..) => Value::Object(
                self.statuses()
                    .into_iter()
                    .map(|(client, status)| (client.to_owned(), Value::from(status)))
                    .collect(),
            ),
            ClientList::Other(value) => (**value).clone(),
        }
    }
}

#[derive(Default)]
pub struct PresenceStore {
    // Local display policy. Keep the gateway cache current for switching back without reconnecting.
    hidden_users: Arc<HashSet<Id>>,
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
    /// Everyone whose presence was ever asked for, and by which readers (`reading`). A presence of anyone else
    /// changes nothing on screen, so its update needs no redraw (`Stores::unseen_by_views`). It only grows: a view
    /// that read someone once may show them again.
    asked: std::sync::Mutex<HashMap<Id, u32>>,
    /// Set once everyone's presence was read at once (`all`): from then on every update may show.
    asked_all: std::sync::atomic::AtomicBool,
    /// Not in the pinned client: when people went offline (the app's LastOnline plugin).
    pub last_online: crate::last_online::LastOnline,
}

thread_local! {
    /// Who reads presences on this thread now (`reading`); 0 while nobody said.
    static READER: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The reader bit of a presence asked for while no reader was named.
pub const ANY_READER: u32 = 1 << 31;

/// Until the guard is dropped, a presence asked for on this thread is remembered as asked by `reader`: one or more
/// bits below `ANY_READER` that the caller gives a meaning (an area of the window). An update of that presence then
/// concerns those areas only (`PresenceStore::asked_by`).
pub fn reading(reader: u32) -> Reading {
    Reading(READER.replace(reader & !ANY_READER))
}

/// The reader named on this thread now (`reading`); 0 when nobody is.
pub fn reader() -> u32 {
    READER.get()
}

/// Restores the reader that was reading before (`reading`).
pub struct Reading(u32);

impl Drop for Reading {
    fn drop(&mut self) {
        READER.set(self.0);
    }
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

/// What an incoming presence tells of.
#[derive(Clone, Copy)]
enum Told {
    /// How things are, as a new session or a list of members answers.
    State,
    /// A change that happens now.
    Change,
    /// A row of a member list sent whole.
    Row,
    /// A row of a member list that changes now.
    RowChange,
}

impl PresenceStore {
    /// Change the local read filter, preserving the gateway cache for instant restoration.
    pub fn set_hidden_users(&mut self, users: Arc<HashSet<Id>>) -> bool {
        if Arc::ptr_eq(&self.hidden_users, &users) {
            return false;
        }
        let changed = self.hidden_users != users;
        self.hidden_users = users;
        changed
    }

    pub fn shows(&self, user: Id) -> bool {
        self.me == Some(user) || self.hidden_users.is_empty() || !self.hidden_users.contains(&user)
    }

    /// Tells the store whose presence to ignore (`_.default.getId()` in 290863's `v` and `P`).
    pub fn set_current_user(&mut self, me: Option<Id>) {
        if self.me != me {
            self.last_online.forget_all();
        }
        self.me = me;
        self.own = None;
    }

    /// Sets the account's own status and activities (what its presence update carries).
    pub fn set_own(&mut self, status: &str, activities: Vec<Value>) {
        self.revision += 1;
        self.own = Some(Presence {
            status: status.to_owned(),
            activities: Activities(ActivityData::Ready(activities)),
            clients: Clients::default(),
            revision: self.revision,
            processed_at: 0,
        });
    }

    pub fn get(&self, user: Id, guild: Option<Id>) -> Option<&Presence> {
        if !self.shows(user) {
            return None;
        }
        self.for_start_cache(user, guild)
    }

    /// The start cache restores gateway rows, so never write a local display override into it.
    pub fn for_start_cache(&self, user: Id, guild: Option<Id>) -> Option<&Presence> {
        self.mark_asked(user);
        if self.me == Some(user)
            && let Some(own) = &self.own
        {
            return Some(own);
        }
        if let Some(guild) = guild {
            return self.entries.get(&(Some(guild), user));
        }
        self.newest(user)
    }

    /// The copy of `user`'s presence that tells of their last change.
    fn newest(&self, user: Id) -> Option<&Presence> {
        self.by_user
            .get(&user)?
            .iter()
            .filter_map(|scope| self.entries.get(&(*scope, user)))
            .max_by_key(|presence| presence.age_order())
    }

    fn seen_online(&self, user: Id) -> bool {
        self.newest(user)
            .is_some_and(|presence| !Self::offline(&presence.status))
    }

    /// Remembers that a view asked for `user`'s presence, found or not, and which reader it was (`reading`).
    pub fn mark_asked(&self, user: Id) {
        let reader = match READER.get() {
            0 => ANY_READER,
            reader => reader,
        };
        *self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(user)
            .or_default() |= reader;
    }

    /// Whether anything ever asked for `user`'s presence.
    pub fn was_asked(&self, user: Id) -> bool {
        self.asked_by(user) != 0
    }

    /// The readers that ever asked for `user`'s presence: their bits, with `ANY_READER` for one that named none.
    pub fn asked_by(&self, user: Id) -> u32 {
        if self.asked_all.load(std::sync::atomic::Ordering::Relaxed) {
            return u32::MAX;
        }
        self.asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&user)
            .copied()
            .unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number and encoded byte count of inactive activity lists, without decoding them.
    pub fn saved_activity_usage(&self) -> (usize, usize) {
        self.entries
            .values()
            .map(|p| p.activities.saved_bytes())
            .filter(|&n| n > 0)
            .fold((0, 0), |(count, total), n| (count + 1, total + n))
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
        if !self.shows(user) {
            return None;
        }
        self.spotify_activity_for_sync(user)
    }

    /// Listen Along playback and invite messages need the host's real activity even
    /// when the local presence filter hides it on their profile.
    pub fn spotify_activity_for_sync(&self, user: Id) -> Option<(Option<Id>, &Value)> {
        self.mark_asked(user);
        fn find_spotify(presence: &Presence) -> Option<&Value> {
            if !presence
                .activities
                .may_have_party(|id| id.starts_with("spotify:"))
            {
                return None;
            }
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
                find_spotify(presence).map(|activity| (presence.age_order(), Some(gid), activity))
            })
            .max_by_key(|(age, _, _)| *age);
        if let Some(friend) = friend {
            if let Some(activity) = find_spotify(friend) {
                return match best_guild {
                    Some((guild_age, guild_scope, guild_act)) if guild_age > friend.age_order() => {
                        Some((guild_scope, guild_act))
                    }
                    _ => Some((None, activity)),
                };
            }
            if let Some((guild_age, guild_scope, guild_act)) = best_guild {
                return (guild_age > friend.age_order()).then_some((guild_scope, guild_act));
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
    /// Does not mark `asked_all`, preserving view-driven redraw filtering; the members found are marked as asked.
    pub fn party_members(&self, party_id: &str) -> Vec<Id> {
        let mut members = Vec::new();
        let has_party = |presence: &Presence| {
            !Self::offline(&presence.status)
                && presence.activities.may_have_party(|id| id == party_id)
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
        for member in &members {
            self.mark_asked(*member);
        }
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
        let removed = self.prune_with_rows(
            max_entries,
            active_guilds,
            protected_users,
            std::iter::empty(),
        );
        self.pack_unread(active_guilds, protected_users);
        removed
    }

    /// Whether [`Self::prune_with_rows`] has anything to let go of.
    pub(crate) fn over(&self, max_entries: usize) -> bool {
        let asked = self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        self.entries.len() > max_entries || asked > max_entries
    }

    /// A cached member row may be displayed again without another gateway
    /// update. Within the same priority tier, discard unlisted presences
    /// first. Listed entries still count toward the limit and can be packed.
    pub(crate) fn prune_with_rows(
        &mut self,
        max_entries: usize,
        active_guilds: &HashSet<Id>,
        protected_users: &HashSet<Id>,
        rows: impl Iterator<Item = (Id, Id)>,
    ) -> usize {
        let mut removed = 0;
        if self.entries.len() > max_entries {
            let excess = self.entries.len() - max_entries;
            // Only allocate under pressure. Never collect the empty page
            // slots of large guilds or rows which have no rich presence.
            let listed: HashSet<_> = rows
                .filter(|&(guild, user)| {
                    !protected_users.contains(&user)
                        && self.entries.contains_key(&(Some(guild), user))
                })
                .collect();
            let mut candidates: Vec<_> = self
                .entries
                .iter()
                .filter_map(|(&(scope, user), presence)| {
                    let guild = scope?;
                    if self.me == Some(user) || protected_users.contains(&user) {
                        return None;
                    }
                    Some((
                        active_guilds.contains(&guild),
                        listed.contains(&(guild, user)),
                        presence.revision,
                        guild,
                        user,
                    ))
                })
                .collect();
            candidates.sort_unstable();
            for (_, _, _, guild, user) in candidates.into_iter().take(excess) {
                self.remove_entry(Some(guild), user);
                removed += 1;
            }
        }
        let mut asked = self
            .asked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if asked.len() > max_entries {
            let me = self.me;
            let by_user = &self.by_user;
            asked.retain(|user, _| {
                me == Some(*user) || protected_users.contains(user) || by_user.contains_key(user)
            });
            crate::shrink_map_if_sparse(&mut asked);
        }
        removed
    }

    /// Encodes the activities that something read and nothing in `active_guilds` or `protected_users` will read again
    /// soon. Identities, scope priority and status stay available to every reader.
    pub(crate) fn pack_unread(
        &mut self,
        active_guilds: &HashSet<Id>,
        protected_users: &HashSet<Id>,
    ) {
        for (&(scope, user), presence) in &mut self.entries {
            if let Some(guild) = scope
                && !presence.activities.is_empty()
                && self.me != Some(user)
                && !active_guilds.contains(&guild)
                && !protected_users.contains(&user)
            {
                presence.activities.pack();
            }
        }
        crate::shrink_map_if_sparse(&mut self.entries);
        crate::shrink_map_if_sparse(&mut self.by_user);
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
        self.entries
            .iter()
            .filter_map(|(&(_, user), presence)| self.shows(user).then_some(presence))
    }

    /// 290863: web sessions do not suppress the mobile indicator; online desktop or VR sessions do.
    pub fn is_mobile_online(&self, user: Id) -> bool {
        self.get(user, None).is_some_and(|presence| {
            presence.clients.get("mobile") == Some("online")
                && presence.clients.get("desktop") != Some("online")
                && presence.clients.get("vr") != Some("online")
        })
    }

    /// The time the copies of one change are ordered by. A copy without one is newer than all that is known, but a row
    /// of a member list, which may have been made earlier, is not.
    fn processed_at(&self, user: Id, data: &Value, listed: bool) -> u64 {
        if let Some(at) = id(&data["processed_at_timestamp"]) {
            return at;
        }
        let known = self
            .by_user
            .get(&user)
            .into_iter()
            .flatten()
            .filter_map(|scope| self.entries.get(&(*scope, user)))
            .map(|presence| presence.processed_at)
            .max()
            .unwrap_or(0);
        match known {
            0 => 0,
            known if listed => known - 1,
            known => known + 1,
        }
    }

    fn update(&mut self, guild: Option<Id>, user: Option<Id>, data: &Value) {
        self.update_from(guild, user, data, Told::State);
    }

    /// One change reaches the friend list and every shared server as a copy of its own, some of them half a minute
    /// late: 290863 `y` shows the one Discord handled last (`processedAtTimestamp`), not the one that came last.
    fn update_from(&mut self, guild: Option<Id>, user: Option<Id>, data: &Value, told: Told) {
        let listed = matches!(told, Told::Row | Told::RowChange);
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
        let processed_at = self.processed_at(user, data, listed);
        if !listed
            && self
                .entries
                .get(&(guild, user))
                .is_some_and(|held| 0 < processed_at && processed_at < held.processed_at)
        {
            return;
        }
        let leaves = matches!(told, Told::Change | Told::RowChange)
            && data["status"].as_str().is_some_and(Self::offline)
            && self.me != Some(user)
            && self.last_online.wanted()
            && self.seen_online(user);
        self.revision += 1;
        if !known {
            self.by_user.entry(user).or_default().push(guild);
        }
        let presence = self.entries.entry((guild, user)).or_default();
        presence.revision = self.revision;
        presence.processed_at = processed_at;
        if let Some(status) = data["status"].as_str() {
            presence.status = status.to_owned();
        }
        if let Some(activities) = data.get("activities") {
            let mut activities: Vec<&Value> = activities.as_array().into_iter().flatten().collect();
            activities.sort_by(|a, b| {
                priority(b)
                    .cmp(&priority(a))
                    .then_with(|| rich(b).cmp(&rich(a)))
                    .then_with(|| {
                        crate::id(&b["created_at"])
                            .unwrap_or(0)
                            .cmp(&crate::id(&a["created_at"]).unwrap_or(0))
                    })
            });
            presence.activities = Activities::arrived(&activities);
        }
        if let Some(clients) = data.get("client_status") {
            presence.clients = Clients::from_value(clients);
        }
        if Self::offline(&presence.status) {
            presence.activities = Activities::default();
            presence.clients = Clients::default();
            self.prune(user);
            if leaves && !self.seen_online(user) {
                self.last_online
                    .went_offline(user, chrono::Utc::now().timestamp_millis());
            }
        } else if self.last_online.of(user).is_some() && self.seen_online(user) {
            self.last_online.forget(user);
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
            "PRESENCE_UPDATE" => self.update_from(guild, None, data, Told::Change),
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
                    let (items, told): (&[Value], Told) = match op["op"].as_str() {
                        Some("SYNC") => (
                            op["items"].as_array().map_or(&[], Vec::as_slice),
                            Told::Row,
                        ),
                        Some("INSERT" | "UPDATE") => {
                            (std::slice::from_ref(&op["item"]), Told::RowChange)
                        }
                        _ => continue,
                    };
                    for item in items {
                        let member = &item["member"];
                        if let Some(presence) = member.get("presence") {
                            self.update_from(guild, id(&member["user"]["id"]), presence, told);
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
    /// Newer copies are greater. Copies of the same change differ only in what a server may not see: the fullest wins.
    fn age_order(&self) -> (u64, u64, u64) {
        let of_same_time = if self.processed_at == 0 {
            self.revision
        } else {
            self.activities.len() as u64
        };
        (self.processed_at, of_same_time, self.revision)
    }

    pub fn custom(&self) -> Option<&Value> {
        self.activities.iter().find(|a| is_custom(a))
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

    #[test]
    fn cached_member_rows_keep_games_before_unlisted_scopes_at_the_same_limit() {
        let mut store = PresenceStore::default();
        for (guild, user) in [(7, 1), (7, 2), (8, 1), (9, 1), (9, 3)] {
            store.dispatch(
                "PRESENCE_UPDATE",
                &serde_json::json!({
                    "guild_id":guild.to_string(),"user":{"id":user.to_string()},"status":"online",
                    "activities":[{"type":0,"name":"Game"}]
                }),
            );
        }
        let none = HashSet::new();
        let active = HashSet::from([9]);
        let listed = [(7, 1), (7, 1), (7, 2), (7, 999)];
        // What was on screen in the selected guild is decoded, and stays so.
        for user in [1, 3] {
            assert_eq!(
                store.get(user, Some(9)).unwrap().activities[0]["name"],
                "Game"
            );
        }
        // An entry sharing a user ID on an unrelated server must not
        // inherit the retention priority of that person's listed row.
        assert_eq!(
            store.prune_with_rows(4, &active, &none, listed.into_iter()),
            1
        );
        assert_eq!(store.len(), 4);
        assert!(store.get(1, Some(8)).is_none());
        assert_eq!(store.saved_activity_usage().0, 2);
        for user in [1, 2] {
            let member = store.get(user, Some(7)).unwrap();
            assert_eq!(member.visible_activities()[0]["name"], "Game");
        }
        // A listed row never displaces a user in the selected guild.
        assert_eq!(
            store.prune_with_rows(2, &active, &none, listed.into_iter()),
            2
        );
        assert_eq!(store.len(), 2);
        assert!(store.get(1, Some(9)).is_some());
        assert!(store.get(3, Some(9)).is_some());
        let unseen = std::iter::from_fn(|| panic!("no row scan below budget"));
        assert_eq!(store.prune_with_rows(2, &active, &none, unseen), 0);
    }

    #[test]
    fn packing_keeps_scope_priority_and_does_not_decode_on_status_queries() {
        let mut store = PresenceStore::default();
        let event = serde_json::json!({
            "guild_id":"7", "user":{"id":"2"}, "status":"online",
            "client_status":{"desktop":"online"},
            "activities":[
                {"name":"Map 🎶","type":0,"details":"İzmir","created_at":18446744073709551610u64,
                 "assets":{"large_image":"logo"},"buttons":["docs"],"unknown":{"array":[null,1,true]}},
                {"name":"Studio","type":0,"created_at":20}
            ]
        });
        store.dispatch("PRESENCE_UPDATE", &event);
        let original = store.get(2, Some(7)).unwrap().activities.to_vec();
        let revision = store.latest_revision(2);
        assert_eq!(
            store.prune_to(100, &Default::default(), &Default::default()),
            0
        );
        let bytes = store.saved_activity_usage();
        assert_eq!(bytes.0, 1);
        assert!(bytes.1 > 0);
        assert_eq!(store.get(2, None).unwrap().status, "online");
        assert_eq!(store.latest_revision(2), revision);
        assert_eq!(store.get(2, Some(7)).unwrap().activities.len(), 2);
        assert!(store.party_members("unrelated").is_empty());
        assert_eq!(store.saved_activity_usage(), bytes);
        assert_eq!(
            store.get(2, Some(7)).unwrap().activities.as_slice(),
            original
        );
        assert_eq!(store.saved_activity_usage(), (0, 0));
        store.prune_to(100, &Default::default(), &Default::default());
        assert_eq!(store.saved_activity_usage(), bytes);
        store.dispatch(
            "PRESENCE_UPDATE",
            &serde_json::json!({"guild_id":"7","user":{"id":"2"},"status":"idle"}),
        );
        assert_eq!(store.saved_activity_usage(), bytes);
        assert_eq!(store.get(2, None).unwrap().activities.as_slice(), original);
        store.prune_to(100, &Default::default(), &Default::default());
        store.dispatch(
            "PRESENCE_UPDATE",
            &serde_json::json!({"guild_id":"7","user":{"id":"2"},"activities":[]}),
        );
        assert_eq!(store.saved_activity_usage(), (0, 0));
        assert!(store.get(2, None).unwrap().activities.is_empty());
    }

    #[test]
    fn hiding_presence_leaves_listen_along_and_cached_rows_intact() {
        let mut store = PresenceStore::default();
        store.dispatch(
            "PRESENCE_UPDATE",
            &serde_json::json!({
                "user": {"id": "2"}, "status": "online",
                "activities": [{"type": 2, "name": "Spotify", "party": {"id": "spotify:2"}}]
            }),
        );
        let hidden = std::sync::Arc::new([2].into());
        assert!(store.set_hidden_users(std::sync::Arc::clone(&hidden)));
        assert!(!store.set_hidden_users(hidden));
        assert!(store.get(2, None).is_none());
        assert!(store.spotify_activity_merged(2).is_none());
        assert_eq!(store.party_members("spotify:2"), [2]);
        assert_eq!(store.for_start_cache(2, None).unwrap().status, "online");
        assert!(!store.is_user_offline(2));
        store.dispatch(
            "PRESENCE_UPDATE",
            &serde_json::json!({
                "user": {"id": "2"}, "status": "online",
                "activities": [{"type": 2, "name": "Spotify", "party": {"id": "spotify:2"},
                    "sync_id": "next", "session_id": "session", "metadata": {"type": "playlist"}}]
            }),
        );
        assert!(store.spotify_activity_merged(2).is_none());
        let (_, next) = store.spotify_activity_for_sync(2).unwrap();
        assert_eq!(next["sync_id"], "next");
        assert_eq!(next["metadata"]["type"], "playlist");
        assert!(store.set_hidden_users(Default::default()));
        assert_eq!(
            store.spotify_activity_merged(2).unwrap().1["sync_id"],
            "next"
        );
    }

    /// A friend changes the song: the friend list hears of it at once, and a shared server then still delivers the
    /// song before. Neither the card nor a Listen Along goes back to it.
    #[test]
    fn a_late_copy_from_a_shared_server_does_not_bring_the_last_song_back() {
        let song = |guild: Option<&str>, track: &str, at: u64| {
            serde_json::json!({"guild_id":guild,"user":{"id":"2"},"status":"online",
                "processed_at_timestamp":at.to_string(),
                "activities":[{"type":2,"name":"Spotify","sync_id":track,"party":{"id":"spotify:1"}}]})
        };
        let mut store = PresenceStore::default();
        let shown = |store: &PresenceStore| {
            let card = store.get(2, None).unwrap().activities[0]["sync_id"].clone();
            let (_, synced) = store.spotify_activity_merged(2).unwrap();
            assert_eq!(card, synced["sync_id"]);
            card
        };
        store.dispatch("PRESENCE_UPDATE", &song(Some("7"), "one", 1_000));
        store.dispatch("PRESENCE_UPDATE", &song(None, "two", 31_000));
        assert_eq!(shown(&store), "two");
        for guild in ["7", "8"] {
            store.dispatch("PRESENCE_UPDATE", &song(Some(guild), "one", 1_200));
            assert_eq!(shown(&store), "two");
        }
        // Not even within one server.
        store.dispatch("PRESENCE_UPDATE", &song(None, "one", 1_300));
        assert_eq!(shown(&store), "two");
        // A member list row carries no time.
        let row = |track: &str| {
            let mut presence = song(None, track, 0);
            presence.as_object_mut().unwrap().remove("processed_at_timestamp");
            serde_json::json!({"guild_id":"9","ops":[{"op":"INSERT","item":{"member":{
                "user":{"id":"2"},"presence":presence}}}]})
        };
        store.dispatch("GUILD_MEMBER_LIST_UPDATE", &row("one"));
        assert_eq!(shown(&store), "two");
        assert_eq!(store.get(2, Some(9)).unwrap().activities[0]["sync_id"], "one");
        store.dispatch("PRESENCE_UPDATE", &song(Some("8"), "three", 60_000));
        assert_eq!(shown(&store), "three");

        // The same change without the song, from a server that may not see it.
        let mut hidden = song(Some("7"), "", 60_000);
        hidden["activities"] = serde_json::json!([]);
        store.dispatch("PRESENCE_UPDATE", &hidden);
        assert_eq!(shown(&store), "three");
    }

    #[test]
    fn saved_parties_can_be_found_and_protected_scopes_stay_hot() {
        let mut store = PresenceStore::default();
        for (guild, user) in [(Some(7u64), 2u64), (Some(8), 3), (Some(8), 4), (None, 5)] {
            store.dispatch("PRESENCE_UPDATE",&serde_json::json!({
                "guild_id":guild,"user":{"id":user},"status":"online",
                "activities":[{"name":"Spotify","type":2,"party":{"id":format!("spotify:{user}")}}]
            }));
        }
        // They arrive encoded; once read, only the unprotected one is encoded again.
        assert_eq!(store.saved_activity_usage().0, 4);
        for (guild, user) in [(Some(7), 2), (Some(8), 3), (Some(8), 4), (None, 5)] {
            assert_eq!(store.get(user, guild).unwrap().activities[0]["type"], 2);
        }
        assert_eq!(store.saved_activity_usage().0, 0);
        store.prune_to(10, &HashSet::from([7]), &HashSet::from([3]));
        assert_eq!(store.saved_activity_usage().0, 1);
        assert!(store.party_members("spotify:5-missing").is_empty());
        assert_eq!(store.saved_activity_usage().0, 1);
        assert_eq!(store.party_members("spotify:4"), [4]);
        assert_eq!(store.spotify_activity_merged(4).unwrap().0, Some(8));
        assert_eq!(store.saved_activity_usage().0, 0);
        store.prune_to(10, &HashSet::from([7]), &HashSet::from([3]));
        store.dispatch(
            "PRESENCE_UPDATE",
            &serde_json::json!({"guild_id":"8","user":{"id":"4"},"status":"offline"}),
        );
        assert!(store.get(4, Some(8)).is_none());
        assert_eq!(store.saved_activity_usage().0, 0);
    }

    /// Nobody reads most presences of a member list: they arrive encoded, sorted as before, and decode when read.
    #[test]
    fn activities_stay_encoded_until_they_are_read() {
        let mut store = PresenceStore::default();
        let song = serde_json::json!({"type":2,"name":"Song","created_at":"5","party":{"id":"spotify:2"}});
        let game = serde_json::json!({"type":0,"name":"Game","timestamps":{"start":1700000000000u64}});
        let odd = serde_json::json!({"type":0,"name":"Half","progress":0.5});
        store.dispatch(
            "GUILD_MEMBER_LIST_UPDATE",
            &serde_json::json!({"guild_id":"7","ops":[{"op":"SYNC","range":[0,1],"items":[
                {"member":{"user":{"id":"2"},"presence":{"status":"online","activities":[song,game]}}},
                {"member":{"user":{"id":"3"},"presence":{"status":"idle","activities":[odd]}}},
            ]}]}),
        );
        assert_eq!(store.saved_activity_usage().0, 1);
        assert_eq!(store.get(2, Some(7)).unwrap().activities.len(), 2);
        assert_eq!(store.saved_activity_usage().0, 1);
        assert_eq!(
            store.get(2, Some(7)).unwrap().activities.as_slice(),
            [game, song]
        );
        assert_eq!(store.saved_activity_usage().0, 0);
        assert_eq!(store.get(3, Some(7)).unwrap().activities.as_slice(), [odd]);
    }

    #[test]
    fn a_line_is_known_without_decoding() {
        let kinds = [
            serde_json::json!({"type":4,"state":" "}),
            serde_json::json!({"type":4,"state":"hi"}),
            serde_json::json!({"type":4,"emoji":{"name":"x"}}),
            serde_json::json!({"type":6,"name":"Hang"}),
            serde_json::json!({"type":0,"name":"Game"}),
            serde_json::json!({"type":0,"name":"Game","progress":0.5}),
            serde_json::json!({"name":"No type"}),
            serde_json::json!({"type":"4","state":""}),
        ];
        let mut lines = 0;
        for first in &kinds {
            for second in kinds.iter().map(Some).chain([None]) {
                let list: Vec<Value> = std::iter::once(first).chain(second).cloned().collect();
                let mut store = PresenceStore::default();
                store.dispatch(
                    "PRESENCE_UPDATE",
                    &serde_json::json!({"user":{"id":"2"},"status":"online","activities":list}),
                );
                let presence = store.get(2, None).unwrap();
                let encoded = store.saved_activity_usage().0;
                let line = presence.activities.has_line();
                assert_eq!(store.saved_activity_usage().0, encoded);
                assert_eq!(
                    line,
                    presence.custom().is_some() || !presence.visible_activities().is_empty(),
                    "{list:?}"
                );
                assert_eq!(presence.activities.has_line(), line);
                lines += u32::from(line);
            }
        }
        assert!((10..72).contains(&lines), "{lines}");
    }

    #[test]
    fn unusual_payloads_avoid_reencoding() {
        let mut data = Activities(ActivityData::Ready(vec![
            serde_json::json!({"timestamp":12.3}),
        ]));
        data.pack();
        assert_eq!(data.saved_bytes(), 0);
        assert_eq!(data[0]["timestamp"], 12.3);
        data = Activities(ActivityData::Ready(vec![
            serde_json::json!({"party":{"id":"one"}}),
            serde_json::json!({"party":{"id":"two"}}),
        ]));
        data.pack();
        assert_eq!(data.saved_bytes(), 0);
        let mut nested = Value::Null;
        for _ in 0..60 {
            nested = serde_json::json!({"key":nested});
        }
        data = Activities(ActivityData::Ready(vec![nested.clone()]));
        data.pack();
        assert_eq!(data.saved_bytes(), 0);
        assert_eq!(data[0], nested);
    }

    use serde_json::json;

    #[test]
    fn client_statuses_are_kept_in_a_few_bytes_and_come_back_as_sent() {
        let sent = json!({"mobile":"idle","desktop":"online","web":"dnd"});
        let clients = Clients::from_value(&sent);
        assert_eq!(
            clients.statuses(),
            [("mobile", "idle"), ("desktop", "online"), ("web", "dnd")]
        );
        assert_eq!(clients.get("desktop"), Some("online"));
        assert_eq!(clients.get("vr"), None);
        assert!(clients.has("web") && !clients.has("embedded"));
        assert_eq!(clients.to_value(), sent);
        assert_eq!(clients.to_value().to_string(), sent.to_string());
        assert!(std::mem::size_of::<Clients>() <= 16);
        // No list and an empty list stay apart, and a client or status not known here is kept as sent.
        assert_eq!(Clients::from_value(&Value::Null).to_value(), Value::Null);
        assert_eq!(Clients::from_value(&json!({})).to_value(), json!({}));
        for odd in [
            json!({"console":"online"}),
            json!({"desktop":"away"}),
            json!({"desktop":1}),
        ] {
            let kept = Clients::from_value(&odd);
            assert_eq!(kept.to_value(), odd);
            assert_eq!(kept.has("desktop"), !odd["desktop"].is_null());
            assert_eq!(kept.get("desktop"), odd["desktop"].as_str());
        }
    }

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
    fn a_presence_remembers_which_readers_asked_for_it() {
        let store = PresenceStore::default();
        assert_eq!(store.asked_by(5), 0);
        {
            let _friends = reading(1 << 3);
            store.get(5, None);
            {
                let _members = reading(1 << 6);
                store.get(5, None);
                store.get(6, None);
            }
            // The outer reader reads again once the inner one is done.
            store.get(7, None);
        }
        assert_eq!(store.asked_by(5), 1 << 3 | 1 << 6);
        assert_eq!(store.asked_by(6), 1 << 6);
        assert_eq!(store.asked_by(7), 1 << 3);
        // Asked with no reader named: anything may show it.
        store.get(6, None);
        assert_eq!(store.asked_by(6), 1 << 6 | ANY_READER);
        assert!(store.was_asked(6) && !store.was_asked(8));
        // Everyone's presence read at once concerns every reader.
        let _ = store.all().count();
        assert_eq!(store.asked_by(8), u32::MAX);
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
