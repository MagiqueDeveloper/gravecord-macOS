//! The lazy member list. Port of `ChannelMemberStore`, module 963307: one list per guild and member list id (the
//! `id` of `GUILD_MEMBER_LIST_UPDATE`), its operations, and the list id a channel reads (`D`).

use crate::collectibles::{AvatarDecoration, Nameplate};
use crate::display_name_styles::DisplayNameStyles;
use crate::fields::fields;
use crate::members::set_ids;
use crate::{Channel, Guild, Id, User, permissions, set_boxed, set_shared, set_str, set_text};
use serde_json::Value;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::ops::Index;
use std::sync::OnceLock;

static UNKNOWN_ROW: Row = Row::Unknown;

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Group {
        id: String,
        count: u64,
    },
    Member {
        /// Boxed so that the unsent slots of a long list (`Unknown`) stay small.
        user: Box<User>,
        nick: Option<String>,
        /// Their role ids; the audit log's user filter reads them.
        roles: Vec<Id>,
        status: String,
        premium_since: Option<Box<str>>,
    },
    /// A slot inside the list that the server has not sent yet.
    Unknown,
}

/// The farthest row a list may reach; the list is dense, so a start past this would allocate a row per slot.
const MAX_LIST_ROWS: usize = 1_000_000;

/// 963307 `O`: the list of a channel @everyone can see.
pub const EVERYONE: &str = "everyone";

fn id_of(value: &Value) -> Option<Id> {
    value.as_str()?.parse().ok()
}

impl Row {
    fn from_value(item: &Value, groups: &[(String, u64)]) -> Self {
        let mut row = Self::Unknown;
        row.read(item, groups);
        row
    }

    /// Whether `from_value` makes a row of the item.
    fn is_one(item: &Value) -> bool {
        item.get("group").is_some() || id_of(&item["member"]["user"]["id"]).is_some()
    }

    /// Makes this the row of `item`. The row of the same member takes only what is different.
    fn read(&mut self, item: &Value, groups: &[(String, u64)]) {
        if let Some(group) = item.get("group") {
            let id = group["id"].as_str().unwrap_or_default().to_owned();
            let count = groups
                .iter()
                .find(|(known, _)| *known == id)
                .map_or(0, |(_, count)| *count);
            *self = Self::Group { id, count };
            return;
        }
        fields!(&item["member"] =>
            account: b"user",
            nickname: b"nick",
            role_ids: b"roles",
            presence: b"presence",
            boosts_since: b"premium_since",
            own_styles: b"display_name_styles",
        );
        fields!(account =>
            user_id: b"id",
            username: b"username",
            global_name: b"global_name",
            avatar: b"avatar",
            discriminator: b"discriminator",
            primary_guild: b"primary_guild",
            bot: b"bot",
            system: b"system",
            collectibles: b"collectibles",
            decoration: b"avatar_decoration_data",
            flags: b"flags",
            public_flags: b"public_flags",
            styles: b"display_name_styles",
        );
        let Some(user_id) = id_of(user_id) else {
            *self = Self::Unknown;
            return;
        };
        if !matches!(self, Self::Member { user, .. } if user.id == user_id) {
            *self = Self::Member {
                user: Box::new(User {
                    id: user_id,
                    ..User::default()
                }),
                nick: None,
                roles: Vec::new(),
                status: String::new(),
                premium_since: None,
            };
        }
        let Self::Member {
            user,
            nick,
            roles,
            status,
            premium_since,
        } = self
        else {
            return;
        };
        set_str(&mut user.username, username.as_str().unwrap_or_default());
        set_text(&mut user.global_name, global_name);
        set_text(&mut user.avatar, avatar);
        set_str(
            &mut user.discriminator,
            discriminator.as_str().unwrap_or("0"),
        );
        set_shared(&mut user.tag, crate::ServerTag::from_value(primary_guild));
        user.bot = bot.as_bool().unwrap_or(false);
        user.system = system.as_bool().unwrap_or(false);
        set_shared(
            &mut user.nameplate,
            Nameplate::from_value(&collectibles["nameplate"]),
        );
        set_boxed(
            &mut user.avatar_decoration,
            AvatarDecoration::from_value(decoration),
        );
        user.flags = flags.as_u64().unwrap_or(0);
        user.public_flags = public_flags.as_u64().unwrap_or(0);
        // 609425: the member's own style wins over the user's.
        set_boxed(
            &mut user.display_name_styles,
            DisplayNameStyles::from_value(own_styles)
                .or_else(|| DisplayNameStyles::from_value(styles)),
        );
        set_text(nick, nickname);
        set_ids(roles, role_ids);
        set_str(status, presence["status"].as_str().unwrap_or("offline"));
        if premium_since.as_deref() != boosts_since.as_str() {
            *premium_since = boosts_since.as_str().map(Box::from);
        }
    }
}

/// Sparse storage for [`MemberList::rows`]: stores only populated (`Group` / `Member`) entries in a
/// `BTreeMap` while tracking the logical row count `len`, so unsent (`Row::Unknown`) slots occupy zero bytes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SparseRows {
    len: usize,
    entries: Entries,
}

/// The rows of [`SparseRows`]. Every change to them forgets who was in them.
#[derive(Clone, Debug, Default)]
struct Entries {
    rows: BTreeMap<usize, Row>,
    /// Everyone in the rows, once asked for: each row holds its person in a place of its own, which may be on the disk
    /// when the list was not shown for a while.
    members: OnceLock<Box<[Id]>>,
}

impl PartialEq for Entries {
    fn eq(&self, other: &Self) -> bool {
        self.rows == other.rows
    }
}

impl std::ops::Deref for Entries {
    type Target = BTreeMap<usize, Row>;
    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

impl std::ops::DerefMut for Entries {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.members.take();
        &mut self.rows
    }
}

impl SparseRows {
    /// Logical number of rows in the list (including unsent `Row::Unknown` slots).
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Number of populated (non-`Unknown`) rows stored in memory.
    pub fn populated_len(&self) -> usize {
        self.entries.len()
    }

    pub fn get(&self, index: usize) -> Option<&Row> {
        (index < self.len).then(|| self.entries.get(&index).unwrap_or(&UNKNOWN_ROW))
    }

    /// Iterates every logical slot `0..self.len()`, yielding `&Row::Unknown` for unsent slots.
    pub fn iter(&self) -> SparseRowsIter<'_> {
        SparseRowsIter {
            rows: self,
            next: 0,
            back: self.len,
        }
    }

    /// Iterates only populated `(index, &Row)` pairs in ascending index order.
    pub fn populated(&self) -> std::collections::btree_map::Iter<'_, usize, Row> {
        self.entries.iter()
    }

    /// Iterates only populated `&Row` values in ascending index order.
    pub fn populated_values(&self) -> std::collections::btree_map::Values<'_, usize, Row> {
        self.entries.values()
    }

    /// Everyone in the rows sent so far. The rows are read only when they changed since the last call.
    pub(crate) fn members(&self) -> &[Id] {
        self.entries.members.get_or_init(|| {
            #[cfg(test)]
            tests::ROWS_READ.set(tests::ROWS_READ.get() + self.entries.len());
            self.entries
                .values()
                .filter_map(|row| match row {
                    Row::Member { user, .. } => Some(user.id),
                    _ => None,
                })
                .collect()
        })
    }

    /// Iterates only populated `&mut Row` values in ascending index order.
    pub fn populated_values_mut(&mut self) -> std::collections::btree_map::ValuesMut<'_, usize, Row> {
        self.entries.values_mut()
    }

    pub fn clear(&mut self) {
        self.len = 0;
        self.entries.clear();
    }

    pub fn push(&mut self, row: Row) {
        let index = self.len;
        self.len += 1;
        if row != Row::Unknown {
            self.entries.insert(index, row);
        }
    }

    pub fn set(&mut self, index: usize, row: Row) {
        assert!(index < self.len, "index {index} out of bounds for len {}", self.len);
        if row == Row::Unknown {
            self.entries.remove(&index);
        } else {
            self.entries.insert(index, row);
        }
    }

    /// Makes the row at `index`, below `len`, the row of `item`.
    fn read(&mut self, index: usize, item: &Value, groups: &[(String, u64)]) {
        match self.entries.entry(index) {
            Entry::Occupied(mut held) => {
                held.get_mut().read(item, groups);
                if *held.get() == Row::Unknown {
                    held.remove();
                }
            }
            Entry::Vacant(place) => {
                let row = Row::from_value(item, groups);
                if row != Row::Unknown {
                    place.insert(row);
                }
            }
        }
    }

    pub fn insert(&mut self, index: usize, row: Row) {
        let at = index.min(self.len);
        let tail = self.entries.split_off(&at);
        for (idx, value) in tail {
            self.entries.insert(idx + 1, value);
        }
        if row != Row::Unknown {
            self.entries.insert(at, row);
        }
        self.len += 1;
    }

    pub fn remove(&mut self, index: usize) -> Row {
        assert!(index < self.len, "index {index} out of bounds for len {}", self.len);
        let removed = self.entries.remove(&index).unwrap_or(Row::Unknown);
        let tail = self.entries.split_off(&(index + 1));
        for (idx, value) in tail {
            self.entries.insert(idx - 1, value);
        }
        self.len -= 1;
        removed
    }

    pub fn resize_unknown(&mut self, new_len: usize) {
        if new_len < self.len {
            let _ = self.entries.split_off(&new_len);
        }
        self.len = new_len;
    }
}

impl Index<usize> for SparseRows {
    type Output = Row;

    fn index(&self, index: usize) -> &Self::Output {
        assert!(index < self.len, "index {index} out of bounds for len {}", self.len);
        self.entries.get(&index).unwrap_or(&UNKNOWN_ROW)
    }
}

pub struct SparseRowsIter<'a> {
    rows: &'a SparseRows,
    next: usize,
    back: usize,
}

impl<'a> Iterator for SparseRowsIter<'a> {
    type Item = &'a Row;

    fn next(&mut self) -> Option<Self::Item> {
        if self.next >= self.back {
            return None;
        }
        let idx = self.next;
        self.next += 1;
        Some(self.rows.entries.get(&idx).unwrap_or(&UNKNOWN_ROW))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.back.saturating_sub(self.next);
        (remaining, Some(remaining))
    }
}

impl DoubleEndedIterator for SparseRowsIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.next >= self.back {
            return None;
        }
        self.back -= 1;
        Some(self.rows.entries.get(&self.back).unwrap_or(&UNKNOWN_ROW))
    }
}

impl ExactSizeIterator for SparseRowsIter<'_> {}

impl<'a> IntoIterator for &'a SparseRows {
    type Item = &'a Row;
    type IntoIter = SparseRowsIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl From<Vec<Row>> for SparseRows {
    fn from(rows: Vec<Row>) -> Self {
        let len = rows.len();
        let entries = rows
            .into_iter()
            .enumerate()
            .filter(|(_, row)| *row != Row::Unknown)
            .collect();
        Self {
            len,
            entries: Entries {
                rows: entries,
                members: OnceLock::new(),
            },
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemberList {
    pub rows: SparseRows,
    pub groups: Vec<(String, u64)>,
    /// The row each group's header sits at (`setGroups`: each group takes its header and `count` rows).
    group_starts: Vec<usize>,
}

impl MemberList {
    /// `GUILD_MEMBER_LIST_UPDATE`: the operations in order, then `setGroups`, which sizes the list to its groups (a
    /// header and `count` rows each): rows past the end are dropped and the slots not sent yet are `Unknown`.
    pub fn apply(&mut self, data: &Value) {
        for op in data["ops"].as_array().into_iter().flatten() {
            match op["op"].as_str() {
                Some("SYNC") => self.sync(op),
                Some("INVALIDATE") => self.invalidate(op),
                Some("INSERT") => {
                    let row = Row::from_value(&op["item"], &self.groups);
                    let index = op["index"].as_u64().unwrap_or(0) as usize;
                    // `insert` leaves the list alone for a member without a user.
                    if row != Row::Unknown && self.rows.len() < MAX_LIST_ROWS {
                        self.rows.insert(index.min(self.rows.len()), row);
                    }
                }
                Some("UPDATE") => {
                    // `update` leaves the list alone for a member without a user.
                    let item = &op["item"];
                    if let Some(index) = op["index"].as_u64().map(|index| index as usize)
                        && Row::is_one(item)
                        && index < MAX_LIST_ROWS
                    {
                        // `this.rows[e] = ...` past the end grows the array; `setGroups` sizes it after.
                        if self.rows.len() <= index {
                            self.rows.resize_unknown(index + 1);
                        }
                        self.rows.read(index, item, &self.groups);
                    }
                }
                Some("DELETE") => {
                    let index = op["index"].as_u64().unwrap_or(u64::MAX) as usize;
                    if index < self.rows.len() {
                        self.rows.remove(index);
                    }
                }
                _ => {}
            }
        }
        if let Some(groups) = data["groups"].as_array() {
            self.set_groups(groups);
        }
    }

    /// `setGroups`: the groups in order, each with its header row and `count` (at least 0) rows after it.
    fn set_groups(&mut self, groups: &[Value]) {
        self.groups.clear();
        self.group_starts.clear();
        let mut total = 0usize;
        for group in groups {
            let count = group["count"].as_i64().unwrap_or(0).max(0) as u64;
            self.groups
                .push((group["id"].as_str().unwrap_or_default().to_owned(), count));
            self.group_starts.push(total);
            total = total.saturating_add(count as usize).saturating_add(1);
        }
        self.rows.resize_unknown(total.min(MAX_LIST_ROWS));
        for row in self.rows.populated_values_mut() {
            if let Row::Group { id, count } = row
                && let Some((_, known)) = self.groups.iter().find(|(group, _)| group == id)
            {
                *count = *known;
            }
        }
    }

    /// The rows the groups' headers sit at, in order.
    pub fn header_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.group_starts.iter().copied()
    }

    /// The group whose header sits at `index`. The official list draws its section headers from the groups
    /// (289287 `renderSection`), so a header shows before its row is sent.
    pub fn group_at(&self, index: usize) -> Option<(&str, u64)> {
        let position = self.group_starts.binary_search(&index).ok()?;
        self.groups
            .get(position)
            .map(|(id, count)| (id.as_str(), *count))
    }

    /// `GUILD_MEMBER_UPDATE` (module 963307 `rebuildMember`): the listed row of that user takes the new nickname and
    /// roles; rows of other users, and the group sizes, only change through list operations.
    pub fn member_updated(&mut self, data: &Value) {
        let Some(user) = id_of(&data["user"]["id"]) else {
            return;
        };
        for row in self.rows.populated_values_mut() {
            if let Row::Member {
                user: listed,
                nick,
                roles,
                premium_since,
                ..
            } = row
                && listed.id == user
            {
                if data.get("nick").is_some() {
                    *nick = data["nick"].as_str().map(str::to_owned);
                }
                if let Some(new) = data["roles"].as_array() {
                    *roles = new.iter().filter_map(id_of).collect();
                }
                if data.get("premium_since").is_some() {
                    *premium_since = data["premium_since"].as_str().map(Box::from);
                }
            }
        }
    }

    fn range(op: &Value) -> Option<(usize, usize)> {
        let range = op["range"].as_array()?;
        Some((
            range.first()?.as_u64()? as usize,
            range.get(1)?.as_u64()? as usize,
        ))
    }

    /// `sync`: the items fill the rows from the range's start.
    fn sync(&mut self, op: &Value) {
        let Some((start, _)) = Self::range(op) else {
            return;
        };
        let items = op["items"].as_array().map_or(&[][..], Vec::as_slice);
        // A range start beyond any real list (a guild has at most a few million members) is malformed: skip it
        // instead of growing `len` arbitrarily.
        if start > MAX_LIST_ROWS {
            return;
        }
        let end = (start + items.len()).min(MAX_LIST_ROWS);
        if self.rows.len() < end {
            self.rows.resize_unknown(end);
        }
        for (offset, item) in items.iter().enumerate().take(end - start) {
            self.rows.read(start + offset, item, &self.groups);
        }
    }

    /// `invalidate`: the range's rows are unsent again, up to the first that already was.
    fn invalidate(&mut self, op: &Value) {
        let Some((start, end)) = Self::range(op) else {
            return;
        };
        let limit = end.min(self.rows.len().saturating_sub(1));
        if self.rows.is_empty() || start > limit {
            return;
        }
        for index in start..=limit {
            if self.rows.entries.remove(&index).is_none() {
                break;
            }
        }
    }
}

/// The lists of every guild (963307 `v`), and which list of each guild its open channel shows.
#[derive(Clone, Debug, Default)]
pub struct MemberLists {
    lists: HashMap<Id, HashMap<String, MemberList>>,
    shown: HashMap<Id, String>,
}

impl MemberLists {
    /// The list the guild's open channel shows (`show`; the @everyone list until one is set).
    pub fn get(&self, guild: &Id) -> Option<&MemberList> {
        self.list(*guild, self.shown_id(*guild))
    }

    pub fn get_mut(&mut self, guild: &Id) -> Option<&mut MemberList> {
        let shown = self
            .shown
            .get(guild)
            .map_or(EVERYONE, String::as_str)
            .to_owned();
        self.lists.get_mut(guild)?.get_mut(&shown)
    }

    /// One list of a guild by its id.
    pub fn list(&self, guild: Id, list: &str) -> Option<&MemberList> {
        self.lists.get(&guild)?.get(list)
    }

    /// The id of the list the guild's open channel shows.
    pub fn shown_id(&self, guild: Id) -> &str {
        self.shown.get(&guild).map_or(EVERYONE, String::as_str)
    }

    /// The guild's open channel reads the list `list` (963307 `getProps(guildId, channelId)`).
    pub fn show(&mut self, guild: Id, list: &str) {
        if self.shown_id(guild) != list {
            self.shown.insert(guild, list.to_owned());
        }
    }

    /// `GUILD_MEMBER_LIST_UPDATE`: applied to the list its `id` names.
    pub fn apply(&mut self, guild: Id, data: &Value) {
        let list = data["id"].as_str().unwrap_or(EVERYONE).to_owned();
        self.lists
            .entry(guild)
            .or_default()
            .entry(list)
            .or_default()
            .apply(data);
    }

    /// `GUILD_MEMBER_UPDATE`: every list of the guild rebuilds that member.
    pub fn member_updated(&mut self, guild: Id, data: &Value) {
        for list in self
            .lists
            .get_mut(&guild)
            .into_iter()
            .flat_map(HashMap::values_mut)
        {
            list.member_updated(data);
        }
    }

    /// `GUILD_DELETE`: the guild's lists go.
    pub fn remove(&mut self, guild: &Id) -> Option<HashMap<String, MemberList>> {
        self.lists.remove(guild)
    }

    /// `CONNECTION_OPEN`: a new session starts with no list.
    pub fn reset(&mut self) {
        self.lists.clear();
    }

    pub fn values(&self) -> impl Iterator<Item = &MemberList> {
        self.lists.values().flat_map(HashMap::values)
    }

    /// Rows which the gateway has already delivered. A channel switch
    /// may reuse these without a second SYNC, including after a trim.
    pub(crate) fn populated_members(&self) -> impl Iterator<Item = (Id, Id)> + '_ {
        self.lists.iter().flat_map(|(&guild, lists)| {
            lists
                .values()
                .flat_map(move |list| list.rows.members().iter().map(move |&user| (guild, user)))
        })
    }

    /// Total number of cached `(guild, list_id)` member lists across all guilds.
    pub fn list_count(&self) -> usize {
        self.lists.values().map(HashMap::len).sum()
    }

    /// The memory trim: drops each list that is not the one `keep` names for its guild and holds no row, and
    /// forgets which list a guild not in `keep` shows. Returns how many lists were removed.
    ///
    /// A list with rows stays: the gateway takes rows back with INVALIDATE when the channels that read the list are
    /// unsubscribed, and rows dropped here would not come back when one of those channels is subscribed again with
    /// the ranges the gateway already counts as sent (only the next update's groups would, as headers over blanks).
    pub fn retain_kept_or_sent(&mut self, keep: &HashMap<Id, String>) -> usize {
        let mut dropped = 0usize;
        self.lists.retain(|guild, guild_lists| {
            let kept = keep.get(guild);
            let before = guild_lists.len();
            guild_lists
                .retain(|list_id, list| kept == Some(list_id) || list.rows.populated_len() > 0);
            dropped += before - guild_lists.len();
            if guild_lists.capacity() > guild_lists.len().saturating_mul(4)
                && guild_lists.capacity() > 16
            {
                guild_lists.shrink_to_fit();
            }
            !guild_lists.is_empty()
        });
        self.shown.retain(|guild, _| keep.contains_key(guild));
        if self.lists.capacity() > self.lists.len().saturating_mul(4) && self.lists.capacity() > 16
        {
            self.lists.shrink_to_fit();
        }
        dropped
    }

    /// The start cache's list of `guild` is replaced by the live one: the cached list `list` goes, the others stay.
    pub fn remove_list(&mut self, guild: Id, list: &str) {
        if let Some(guild_lists) = self.lists.get_mut(&guild) {
            guild_lists.remove(list);
            if guild_lists.is_empty() {
                self.lists.remove(&guild);
            }
        }
    }

    /// Drops every cached member list except the single active list named in `keep` for each retained guild,
    /// returning how many lists were removed.
    pub fn retain_active(&mut self, keep: &HashMap<Id, String>) -> usize {
        let mut dropped = 0usize;
        self.lists.retain(|guild, guild_lists| {
            let Some(active_list) = keep.get(guild) else {
                dropped += guild_lists.len();
                return false;
            };
            let before = guild_lists.len();
            guild_lists.retain(|list_id, _| list_id == active_list);
            dropped += before - guild_lists.len();
            if guild_lists.capacity() > guild_lists.len().saturating_mul(4)
                && guild_lists.capacity() > 16
            {
                guild_lists.shrink_to_fit();
            }
            !guild_lists.is_empty()
        });
        self.shown.retain(|guild, _| keep.contains_key(guild));
        if self.lists.capacity() > self.lists.len().saturating_mul(4) && self.lists.capacity() > 16
        {
            self.lists.shrink_to_fit();
        }
        if self.shown.capacity() > self.shown.len().saturating_mul(4) && self.shown.capacity() > 16
        {
            self.shown.shrink_to_fit();
        }
        dropped
    }
}

/// 488926 `Ib`: whether @everyone holds `permission` in the channel and no overwrite denies it. A private thread
/// never does; another thread is judged by its parent's overwrites.
fn everyone_can_list(
    guild: &Guild,
    channel: &Channel,
    parent: Option<&Channel>,
    permission: u64,
) -> bool {
    let overwrites = match channel.kind.as_u64() {
        PRIVATE_THREAD => return false,
        ANNOUNCEMENT_THREAD | PUBLIC_THREAD => match parent {
            Some(parent) => &parent.overwrites,
            None => return false,
        },
        _ => &channel.overwrites,
    };
    let everyone = guild.role_permissions.get(&guild.id).copied().unwrap_or(0);
    everyone & permission == permission
        && !overwrites
            .iter()
            .any(|overwrite| overwrite.deny & permission == permission)
}

const ANNOUNCEMENT_THREAD: u64 = 10;
const PUBLIC_THREAD: u64 = 11;
const PRIVATE_THREAD: u64 = 12;

/// 963307 `D`: the member list a channel reads. The channel's own `member_list_id` when it has one; "everyone" when
/// @everyone can see it; else the decimal murmurhash3 (seed 0) of its sorted `allow:<id>`/`deny:<id>` VIEW_CHANNEL
/// overwrites joined with commas. `parent` is a thread's parent channel.
pub fn list_id(guild: &Guild, channel: &Channel, parent: Option<&Channel>) -> String {
    if let Some(id) = &channel.member_list_id {
        return id.clone();
    }
    if everyone_can_list(guild, channel, parent, permissions::VIEW_CHANNEL) {
        return EVERYONE.to_owned();
    }
    let mut entries: Vec<String> = channel
        .overwrites
        .iter()
        .filter_map(|overwrite| {
            if overwrite.allow & permissions::VIEW_CHANNEL == permissions::VIEW_CHANNEL {
                Some(format!("allow:{}", overwrite.id))
            } else if overwrite.deny & permissions::VIEW_CHANNEL == permissions::VIEW_CHANNEL {
                Some(format!("deny:{}", overwrite.id))
            } else {
                None
            }
        })
        .collect();
    entries.sort();
    murmur3(entries.join(",").as_bytes()).to_string()
}

/// Module 181370 (`murmurhash` `v3`): MurmurHash3 x86 32-bit of the UTF-8 bytes, seed 0.
fn murmur3(bytes: &[u8]) -> u32 {
    const C1: u32 = 0xcc9e_2d51;
    const C2: u32 = 0x1b87_3593;
    let mix = |block: u32| block.wrapping_mul(C1).rotate_left(15).wrapping_mul(C2);
    let mut hash = 0u32;
    let (blocks, tail) = bytes.as_chunks::<4>();
    for block in blocks {
        hash ^= mix(u32::from_le_bytes(*block));
        hash = hash
            .rotate_left(13)
            .wrapping_mul(5)
            .wrapping_add(0xe654_6b64);
    }
    if !tail.is_empty() {
        let mut block = 0u32;
        for (shift, byte) in tail.iter().enumerate() {
            block |= u32::from(*byte) << (8 * shift);
        }
        hash ^= mix(block);
    }
    hash ^= bytes.len() as u32;
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85eb_ca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2_ae35);
    hash ^ (hash >> 16)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    thread_local! {
        /// Rows read to learn who is in them ([`SparseRows::members`]).
        pub(crate) static ROWS_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    fn member(id: &str, status: &str) -> Value {
        json!({"member": {"nick": null, "user": {"id": id, "username": format!("user{id}"), "discriminator": "0"}, "presence": {"status": status}}})
    }

    #[test]
    fn the_sent_rows_are_every_known_row_of_the_whole_list_in_its_order() {
        let group = |count| Row::Group {
            id: "online".to_owned(),
            count,
        };
        let mut rows = SparseRows::default();
        rows.resize_unknown(100_000);
        rows.set(3, group(1));
        rows.set(70_000, group(2));
        rows.set(99_999, group(3));
        rows.insert(10, group(4));
        let known = |rows: &SparseRows| -> Vec<Row> {
            rows.iter()
                .filter(|row| **row != Row::Unknown)
                .cloned()
                .collect()
        };
        let sent = |rows: &SparseRows| -> Vec<Row> { rows.populated_values().cloned().collect() };
        assert_eq!(sent(&rows), known(&rows));
        assert_eq!(sent(&rows).len(), 4);
        // A shorter list lets go of the rows past its end.
        rows.resize_unknown(50_000);
        assert_eq!(sent(&rows), known(&rows));
        assert_eq!(sent(&rows).len(), 2);
    }

    #[test]
    fn member_updates_retain_visible_tags_and_bot_identity() {
        let mut item = member("1", "online");
        item["member"]["user"]["bot"] = json!(true);
        item["member"]["premium_since"] = json!("2025-01-05T00:00:00Z");
        item["member"]["user"]["primary_guild"] = json!({
            "identity_enabled": true, "identity_guild_id": "42", "tag": "TEST", "badge": "badge-hash"
        });
        let mut list = MemberList::default();
        list.apply(&json!({"ops":[{"op":"SYNC", "range":[0,0], "items":[item.clone()]}]}));
        let Row::Member {
            user,
            premium_since,
            ..
        } = &list.rows[0]
        else {
            panic!("member expected")
        };
        assert!(user.bot);
        assert_eq!(premium_since.as_deref(), Some("2025-01-05T00:00:00Z"));
        assert_eq!(
            user.tag
                .as_ref()
                .map(|tag| (tag.guild_id, tag.tag.as_str())),
            Some((42, "TEST"))
        );
        item["member"]["user"]["primary_guild"]["identity_enabled"] = json!(false);
        list.apply(&json!({"ops":[{"op":"UPDATE", "index":0, "item":item}]}));
        let Row::Member { user, .. } = &list.rows[0] else {
            panic!("member expected")
        };
        assert!(user.tag.is_none());
    }

    fn names(list: &MemberList) -> Vec<String> {
        list.rows
            .iter()
            .map(|row| match row {
                Row::Group { id, count } => format!("{id}:{count}"),
                Row::Member { user, .. } => user.username.clone(),
                Row::Unknown => "?".to_owned(),
            })
            .collect()
    }

    fn synced() -> MemberList {
        let mut list = MemberList::default();
        list.apply(&json!({
            "groups": [{"id": "online", "count": 2}],
            "ops": [{"op": "SYNC", "range": [0, 99], "items": [{"group": {"id": "online"}}, member("1", "dnd"), member("2", "idle")]}],
        }));
        list
    }

    #[test]
    fn a_member_update_changes_the_listed_nick_and_roles_of_that_user_only() {
        let mut list = synced();
        list.member_updated(
            &json!({"guild_id": "9", "user": {"id": "1"}, "nick": "Nick", "roles": ["7"]}),
        );
        let rows: Vec<(Option<String>, Vec<Id>)> = list
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Member { nick, roles, .. } => Some((nick.clone(), roles.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(rows[0], (Some("Nick".to_owned()), vec![7]));
        assert_eq!(rows[1], (None, vec![]));
        // A later update without `nick` keeps it; a null one clears it.
        list.member_updated(&json!({"user": {"id": "1"}, "roles": []}));
        list.member_updated(&json!({"user": {"id": "2"}, "nick": null}));
        let Row::Member { nick, roles, .. } = &list.rows[1] else {
            panic!("member expected")
        };
        assert_eq!((nick.as_deref(), roles.len()), (Some("Nick"), 0));
    }

    #[test]
    fn sync_fills_groups_and_members() {
        assert_eq!(names(&synced()), ["online:2", "user1", "user2"]);
    }

    #[test]
    fn sync_keeps_presence() {
        assert!(matches!(&synced().rows[1], Row::Member { status, .. } if status == "dnd"));
    }

    #[test]
    fn sync_past_the_end_leaves_unknown_slots() {
        let mut list = MemberList::default();
        list.apply(&json!({"groups": [{"id": "online", "count": 3}], "ops": [{"op": "SYNC", "range": [2, 3], "items": [member("1", "dnd")]}]}));
        assert_eq!(names(&list), ["?", "?", "user1", "?"]);
    }

    #[test]
    fn the_groups_size_the_list_and_place_their_headers() {
        let mut list = MemberList::default();
        list.apply(&json!({
            "groups": [{"id": "1", "count": 2}, {"id": "online", "count": 250}, {"id": "offline", "count": 0}],
            "ops": [{"op": "SYNC", "range": [0, 99], "items": [{"group": {"id": "1"}}, member("1", "online")]}],
        }));
        // 3 headers and 252 rows.
        assert_eq!(list.rows.len(), 255);
        assert_eq!(list.group_at(0), Some(("1", 2)));
        assert_eq!(list.group_at(3), Some(("online", 250)));
        assert_eq!(list.group_at(254), Some(("offline", 0)));
        assert_eq!(list.group_at(1), None);
        // A smaller list drops its rows past the new end; the rows it keeps change only through operations.
        list.apply(&json!({"groups": [{"id": "online", "count": 1}], "ops": []}));
        assert_eq!(names(&list), ["1:2", "user1"]);
        assert_eq!(list.group_at(0), Some(("online", 1)));
    }

    #[test]
    fn insert_update_and_delete_follow_their_indexes() {
        let mut list = synced();
        list.apply(&json!({"groups": [{"id": "online", "count": 3}], "ops": [{"op": "INSERT", "index": 1, "item": member("9", "online")}]}));
        assert_eq!(names(&list), ["online:3", "user9", "user1", "user2"]);
        list.apply(&json!({"groups": [{"id": "online", "count": 3}], "ops": [{"op": "UPDATE", "index": 2, "item": member("7", "idle")}]}));
        assert_eq!(names(&list), ["online:3", "user9", "user7", "user2"]);
        list.apply(&json!({"groups": [{"id": "online", "count": 2}], "ops": [{"op": "DELETE", "index": 1}]}));
        assert_eq!(names(&list), ["online:2", "user7", "user2"]);
    }

    #[test]
    fn invalidate_clears_a_range() {
        let mut list = synced();
        list.apply(&json!({"groups": [{"id": "online", "count": 2}], "ops": [{"op": "INVALIDATE", "range": [1, 2]}]}));
        assert_eq!(names(&list), ["online:2", "?", "?"]);
    }

    #[test]
    fn invalidate_stops_at_the_first_unsent_row() {
        let mut list = MemberList::default();
        list.apply(&json!({"groups": [{"id": "online", "count": 4}], "ops": [
            {"op": "SYNC", "range": [0, 1], "items": [{"group": {"id": "online"}}, member("1", "online")]},
            {"op": "SYNC", "range": [3, 4], "items": [member("3", "online"), member("4", "online")]},
        ]}));
        list.apply(&json!({"groups": [{"id": "online", "count": 4}], "ops": [{"op": "INVALIDATE", "range": [1, 4]}]}));
        assert_eq!(names(&list), ["online:4", "?", "?", "user3", "user4"]);
    }

    #[test]
    fn bad_indexes_are_ignored() {
        let mut list = synced();
        list.apply(&json!({"groups": [{"id": "online", "count": 2}], "ops": [{"op": "DELETE", "index": 50}, {"op": "UPDATE", "index": 50, "item": member("1", "dnd")}]}));
        assert_eq!(list.rows.len(), 3);
    }

    #[test]
    fn a_range_start_far_past_any_list_is_skipped() {
        let mut list = synced();
        list.apply(&json!({"ops": [{"op": "SYNC", "range": [u64::MAX / 2, u64::MAX / 2 + 99], "items": [member("9", "online")]}]}));
        list.apply(&json!({"ops": [{"op": "SYNC", "range": [4_000_000_000u64, 4_000_000_099u64], "items": [member("9", "online")]}]}));
        assert_eq!(list.rows.len(), 3);
    }

    #[test]
    fn an_unsent_slot_stays_small() {
        // A guild's list is as long as its groups; the unsent slots must not each carry a user.
        assert!(
            std::mem::size_of::<Row>() <= 96,
            "{}",
            std::mem::size_of::<Row>()
        );
    }

    #[test]
    fn each_list_id_keeps_its_own_rows() {
        let mut lists = MemberLists::default();
        lists.apply(7, &json!({"id": "everyone", "groups": [{"id": "online", "count": 1}], "ops": [{"op": "SYNC", "range": [0, 99], "items": [{"group": {"id": "online"}}, member("1", "online")]}]}));
        lists.apply(7, &json!({"id": "123", "groups": [{"id": "online", "count": 1}], "ops": [{"op": "SYNC", "range": [0, 99], "items": [{"group": {"id": "online"}}, member("2", "online")]}]}));
        // The other list going away (its channel left the subscription) leaves the shown one whole.
        lists.apply(7, &json!({"id": "123", "groups": [{"id": "online", "count": 1}], "ops": [{"op": "INVALIDATE", "range": [0, 99]}]}));
        assert_eq!(names(lists.get(&7).unwrap()), ["online:1", "user1"]);
        lists.show(7, "123");
        assert_eq!(names(lists.get(&7).unwrap()), ["?", "?"]);
        lists.member_updated(7, &json!({"user": {"id": "1"}, "nick": "N"}));
        assert!(
            matches!(&lists.list(7, "everyone").unwrap().rows[1], Row::Member { nick: Some(nick), .. } if nick == "N")
        );
        lists.reset();
        assert!(lists.get(&7).is_none());
    }

    #[test]
    fn murmur3_matches_the_official_module() {
        // Values of module 181370 for these inputs.
        assert_eq!(murmur3(b""), 0);
        assert_eq!(murmur3(b"foo"), 0xf6a5_c420);
        assert_eq!(murmur3(b"hello"), 0x248b_fa47);
        assert_eq!(murmur3(b"allow:30"), 3_939_944_384);
    }

    fn guild_with(everyone: u64) -> Guild {
        let mut guild = Guild {
            id: 100,
            ..Guild::default()
        };
        guild.role_permissions.insert(100, everyone);
        guild
    }

    fn channel_with(kind: u64, overwrites: Vec<permissions::Overwrite>) -> Channel {
        let mut channel = Channel::from_value(&json!({"id": "5", "type": kind})).unwrap();
        channel.overwrites = overwrites;
        channel
    }

    fn overwrite(id: Id, allow: u64, deny: u64) -> permissions::Overwrite {
        permissions::Overwrite {
            id,
            kind: 0,
            allow,
            deny,
        }
    }

    #[test]
    fn a_channel_reads_the_list_its_view_overwrites_name() {
        let view = permissions::VIEW_CHANNEL;
        let guild = guild_with(view);
        assert_eq!(list_id(&guild, &channel_with(0, vec![]), None), "everyone");
        // An overwrite that does not touch viewing keeps the @everyone list.
        let other = overwrite(9, 1 << 11, 0);
        assert_eq!(
            list_id(&guild, &channel_with(0, vec![other.clone()]), None),
            "everyone"
        );
        // Denied to @everyone and allowed to a role: the hash of the sorted entries.
        let private = channel_with(
            0,
            vec![overwrite(300, view, 0), overwrite(100, 0, view), other],
        );
        assert_eq!(list_id(&guild, &private, None), "248909577");
        // @everyone without the permission: the hash of no entry.
        assert_eq!(list_id(&guild_with(0), &channel_with(0, vec![]), None), "0");
        // A public thread follows its parent; a private thread never reads the @everyone list.
        let parent = channel_with(0, vec![]);
        assert_eq!(
            list_id(&guild, &channel_with(11, vec![]), Some(&parent)),
            "everyone"
        );
        assert_eq!(
            list_id(&guild, &channel_with(12, vec![]), Some(&parent)),
            "0"
        );
        let mut named = channel_with(0, vec![]);
        named.member_list_id = Some("42".into());
        assert_eq!(list_id(&guild, &named, None), "42");
    }

    #[test]
    fn sparse_rows_only_store_populated_slots_and_shift_accurately() {
        let mut list = MemberList::default();
        list.apply(&json!({
            "groups": [{"id": "online", "count": 61_000}],
            "ops": [
                {"op": "SYNC", "range": [0, 1], "items": [{"group": {"id": "online"}}, member("1", "online")]},
                {"op": "SYNC", "range": [50_000, 50_001], "items": [member("50", "idle"), member("51", "dnd")]}
            ],
        }));
        assert_eq!(list.rows.len(), 61_001);
        assert_eq!(list.rows.populated_len(), 4);
        assert_eq!(list.rows[25_000], Row::Unknown);

        // Insert before gap shifts both near and far populated rows up by 1.
        list.apply(&json!({
            "groups": [{"id": "online", "count": 61_001}],
            "ops": [{"op": "INSERT", "index": 1, "item": member("9", "online")}],
        }));
        assert_eq!(list.rows.populated_len(), 5);
        assert!(matches!(&list.rows[1], Row::Member { user, .. } if user.id == 9));
        assert!(matches!(&list.rows[2], Row::Member { user, .. } if user.id == 1));
        assert!(matches!(&list.rows[50_001], Row::Member { user, .. } if user.id == 50));
        assert!(matches!(&list.rows[50_002], Row::Member { user, .. } if user.id == 51));

        // Delete inside an empty Unknown gap still shifts later populated rows down by 1.
        list.apply(&json!({
            "groups": [{"id": "online", "count": 61_000}],
            "ops": [{"op": "DELETE", "index": 100}],
        }));
        assert_eq!(list.rows.populated_len(), 5);
        assert!(matches!(&list.rows[50_000], Row::Member { user, .. } if user.id == 50));
        assert!(matches!(&list.rows[50_001], Row::Member { user, .. } if user.id == 51));

        // Shrinking via set_groups drops populated rows past the new tail.
        list.apply(&json!({
            "groups": [{"id": "online", "count": 10}],
            "ops": [],
        }));
        assert_eq!(list.rows.len(), 11);
        assert_eq!(list.rows.populated_len(), 3);
    }

    #[test]
    fn retain_active_drops_stale_guild_and_channel_lists() {
        let mut lists = MemberLists::default();
        let sync = |id: &str, uid: &str| {
            json!({
                "id": id,
                "groups": [{"id": "online", "count": 1}],
                "ops": [{"op": "SYNC", "range": [0, 99], "items": [{"group": {"id": "online"}}, member(uid, "online")]}],
            })
        };
        lists.apply(1, &sync("everyone", "10"));
        lists.apply(1, &sync("staff", "11"));
        lists.apply(2, &sync("everyone", "20"));
        lists.apply(3, &sync("everyone", "30"));
        lists.show(1, "staff");
        lists.show(2, "everyone");
        assert_eq!(lists.list_count(), 4);

        let keep = HashMap::from([(1, "staff".to_owned())]);
        assert_eq!(lists.retain_active(&keep), 3);
        assert_eq!(lists.list_count(), 1);
        assert!(lists.list(1, "staff").is_some());
        assert!(lists.list(1, "everyone").is_none());
        assert!(lists.list(2, "everyone").is_none());
        assert!(lists.list(3, "everyone").is_none());
        assert_eq!(lists.shown_id(1), "staff");
    }
}
