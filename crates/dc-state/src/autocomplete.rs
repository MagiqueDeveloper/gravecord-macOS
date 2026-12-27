//! The composer's autocomplete rules. Ports of the query helpers in module 997625 (`AutocompleteUtils`), the type
//! table in module 496533, the current-word rule in module 84046 and match-sorter in module 896170. No UI here.

use crate::members::Member;
use crate::names::{self, InOrder, Within};
use crate::permissions::{self, ADMINISTRATOR, VIEW_CHANNEL};
use crate::{Channel, ChannelKind, Guild, Id, Thread, User};
use std::borrow::Cow;
use std::collections::HashMap;
use unicode_normalization::char::decompose_canonical;
use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick, is_nfd_quick};

/// How many member results one query keeps (`limit: 10`).
pub const LIMIT: usize = 10;
/// `MENTION_EVERYONE`.
pub const MENTION_EVERYONE: u64 = 1 << 17;

/// `sS`: the text without combining marks.
pub fn strip_marks(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    if text.is_ascii() {
        plain.push_str(text);
        return plain;
    }
    for c in text.chars() {
        if c.is_ascii() {
            plain.push(c);
        } else {
            decompose_canonical(c, |part| {
                if !('\u{300}'..='\u{36f}').contains(&part) {
                    plain.push(part);
                }
            });
        }
    }
    // Other marks still have to be put in order, and what belongs together put together.
    if is_nfc_quick(plain.chars()) != IsNormalized::Yes {
        plain = plain.nfc().collect();
    }
    plain
}

/// `S8`: the confusables skeleton of the text, in lower case.
pub fn skeleton(text: &str) -> String {
    let mut mapped = String::with_capacity(text.len());
    let mut map = |c: char| match names::skeleton_of(c) {
        Some(other) => mapped.push_str(other),
        None => mapped.push(c),
    };
    if is_nfd_quick(text.chars()) == IsNormalized::Yes {
        text.chars().for_each(&mut map);
    } else {
        text.nfd().for_each(&mut map);
    }
    if is_nfd_quick(mapped.chars()) != IsNormalized::Yes {
        mapped = mapped.nfd().collect();
    }
    mapped.to_lowercase()
}

/// Module 91871: every character of `query` appears in `text` in order.
pub fn fuzzy(query: &str, text: &str) -> bool {
    // Of two texts of one length only the same one has every character in order.
    let mut rest = text.chars();
    query
        .chars()
        .all(|wanted| rest.by_ref().any(|found| found == wanted))
}

/// A query as the names of channels are scored with it (`eT`).
struct TextQuery {
    lower: String,
    /// The query in a name in order. Unlike everything else it takes the name's letters as they are written.
    order: Option<InOrder>,
}

impl TextQuery {
    fn new(query: &str) -> Self {
        let lower = query.to_lowercase();
        Self {
            order: InOrder::exact(&lower).filter(|_| lower.is_ascii()),
            lower,
        }
    }

    /// How well `text` matches: 10 exact, 7 prefix, 5 contained, 3 every word contained, 1 fuzzy, 0 none.
    fn score(&self, text: &str) -> u32 {
        let lower = if text.is_ascii() {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(text.to_lowercase())
        };
        let (name, wanted) = (lower.as_bytes(), self.lower.as_bytes());
        if names::starts(name, wanted) {
            return if name.len() == wanted.len() { 10 } else { 7 };
        }
        if names::contains(name, wanted) {
            return 5;
        }
        if self
            .lower
            .split([',', ' '])
            .all(|part| names::contains(name, part.as_bytes()))
        {
            return 3;
        }
        u32::from(match &self.order {
            Some(order) => order.within(text.as_bytes()),
            None => fuzzy(&self.lower, text),
        })
    }
}

/// A query as match-sorter (module 896170) compares names with it.
struct RankQuery {
    plain: String,
    lower: String,
    length: usize,
    /// The query in a name in order, without which no rank is given.
    order: Option<InOrder>,
}

impl RankQuery {
    fn new(query: &str) -> Self {
        let plain = strip_marks(query);
        let lower = plain.to_lowercase();
        Self {
            order: InOrder::new(&lower).filter(|_| lower.is_ascii()),
            length: plain.chars().count(),
            plain,
            lower,
        }
    }

    /// match-sorter's rank of `value` (`u` in module 896170), 0 when it does not match.
    fn rank(&self, value: &str) -> f64 {
        if value.is_ascii() {
            return self.rank_plain(value, value);
        }
        let plain = strip_marks(value);
        let lower = plain.to_lowercase();
        self.rank_plain(&plain, &lower)
    }

    /// `rank` for a value without marks and the same in lower case, which one in ASCII need not be.
    fn rank_plain(&self, value: &str, lower: &str) -> f64 {
        if let Some(order) = &self.order
            && !order.within(lower.as_bytes())
        {
            return 0.;
        }
        if self.length > value.chars().count() {
            return 0.;
        }
        if value == self.plain {
            return 7.;
        }
        let (bytes, wanted) = (lower.as_bytes(), self.lower.as_bytes());
        if names::starts(bytes, wanted) {
            return if bytes.len() == wanted.len() { 6. } else { 5. };
        }
        let mut contained = false;
        for at in 1..=bytes.len().saturating_sub(wanted.len()) {
            if names::starts(&bytes[at..], wanted) {
                contained = true;
                if bytes[at - 1] == b' ' {
                    return 4.;
                }
            }
        }
        if contained {
            return 3.;
        }
        let mut query = self.lower.chars();
        if query.clone().count() == 1 {
            return 0.;
        }
        let acronym: String = lower
            .split([' ', '-'])
            .filter_map(|part| part.chars().next())
            .collect();
        if names::contains(acronym.as_bytes(), wanted) {
            return 2.;
        }
        // How far the first places that have the query in order lie apart.
        let (mut first, mut last) = (None, 0);
        let mut next = query.next();
        for (at, c) in lower.chars().enumerate() {
            if Some(c.to_ascii_lowercase()) == next {
                first.get_or_insert(at);
                last = at + 1;
                next = query.next();
            }
        }
        if next.is_some() {
            return 0.;
        }
        1. + 1. / (last - first.unwrap_or(0)) as f64
    }
}

#[cfg(test)]
pub(crate) fn rank(value: &str, query: &str) -> f64 {
    RankQuery::new(query).rank(value)
}

/// match-sorter over names: the indexes of those that match, best first, ties by name.
pub fn match_sort(names: &[&str], query: &str) -> Vec<usize> {
    let query = RankQuery::new(query);
    let mut ranked: Vec<(f64, u64, usize)> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (query.rank(name), index))
        .filter(|(rank, _)| *rank >= 1.)
        .map(|(rank, index)| (rank, names::first_bytes_lower(names[index]), index))
        .collect();
    ranked.sort_unstable_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| names::compare_lower(names[a.2], names[b.2]))
            .then_with(|| names[a.2].cmp(names[b.2]))
            .then_with(|| a.2.cmp(&b.2))
    });
    ranked.into_iter().map(|(_, _, index)| index).collect()
}

/// What the word before the caret asks the list for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mention,
    Channel,
    /// `#!`: voice channels.
    VoiceChannel,
    Emoji,
    Command,
    /// `+:` at the start of the text: the emoji to react to the last message with (`REACTIONS`, module 496533).
    Reaction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub kind: Kind,
    /// The text after the sentinel, in lower case (`findMatchingAutocompleteType` lower-cases it).
    pub query: String,
    /// Where the word starts and the caret sits, as byte offsets: what an insertion replaces.
    pub start: usize,
    pub end: usize,
}

/// `getCurrentWord` and `findMatchingAutocompleteType`: the word ends at the caret and starts after the last space.
/// `private` is a DM, where channels and global mentions do not apply.
pub fn detect(text: &str, caret: usize, private: bool) -> Option<Trigger> {
    if caret > text.len() || !text.is_char_boundary(caret) || text.trim().is_empty() {
        return None;
    }
    let before = &text[..caret];
    let start = before
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(index, c)| index + c.len_utf8());
    let word = &before[start..];
    let make = |kind, sentinel: usize| Trigger {
        kind,
        query: word[sentinel..].to_lowercase(),
        start,
        end: caret,
    };
    if let Some(rest) = word.strip_prefix(':')
        && rest.chars().count() > 1
    {
        return Some(make(Kind::Emoji, 1));
    }
    // `REACTIONS` (sentinel `+:`) matches only the text's first word (`currentWordIsAtStart`).
    if word.starts_with("+:") && before[..start].trim().is_empty() {
        return Some(make(Kind::Reaction, 2));
    }
    if word.starts_with('#') && !private {
        return Some(match word.strip_prefix("#!") {
            Some(_) => make(Kind::VoiceChannel, 2),
            None => make(Kind::Channel, 1),
        });
    }
    if word.starts_with('@') {
        return Some(make(Kind::Mention, 1));
    }
    if text.starts_with('/') {
        return Some(Trigger {
            kind: Kind::Command,
            query: text[1..caret.max(1)].to_lowercase(),
            start: 0,
            end: caret,
        });
    }
    None
}

/// A member the list can show: who, and the name to rank by.
#[derive(Clone, Debug, PartialEq)]
pub struct Ranked {
    pub index: usize,
    pub score: u32,
}

/// `eN`: members whose username, nickname or global name starts with the query come first (10), then those whose
/// skeleton does or that match loosely (1), each group in the order given; at most `limit`.
pub fn rank_members(query: &str, members: &[(&User, Option<&str>)], limit: usize) -> Vec<Ranked> {
    let query_id = query
        .parse::<Id>()
        .ok()
        .filter(|id| id.to_string() == query);
    let query = MemberQuery::new(query);
    let (mut starts, mut alike, mut loose) = (Vec::new(), Vec::new(), Vec::new());
    for (index, (user, nick)) in members.iter().enumerate() {
        if starts.len() >= limit {
            break;
        }
        let names = [Some(user.username.as_str()), *nick, user.global_name.as_deref()];
        let best = names
            .into_iter()
            .flatten()
            .filter_map(|name| query.hit(name))
            .max();
        if query_id == Some(user.id) || best == Some(MemberHit::Starts) {
            starts.push(index);
        } else if best == Some(MemberHit::Alike) {
            alike.push(index);
        } else if best.is_some() && loose.len() < 50 {
            loose.push(index);
        }
    }
    // Equal scores keep their order: the official comparator never separates them.
    let ranked = |score: u32| move |index| Ranked { index, score };
    starts
        .into_iter()
        .map(ranked(10_000))
        .chain(alike.into_iter().chain(loose).map(ranked(1_000)))
        .take(limit)
        .collect()
}

/// How a member's name matches, weakest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum MemberHit {
    /// The query, or its skeleton, in order.
    Loose,
    /// The skeleton starts with the query's.
    Alike,
    /// The name starts with the query, with its marks or without.
    Starts,
}

/// A query as `eN` compares names of members with it.
struct MemberQuery {
    lower: String,
    skeleton: String,
    skeleton_order: Option<InOrder>,
}

impl MemberQuery {
    fn new(query: &str) -> Self {
        let lower = query.to_lowercase();
        let skeleton = skeleton(&lower);
        Self {
            skeleton_order: InOrder::skeleton(&skeleton),
            skeleton,
            lower,
        }
    }

    fn hit(&self, name: &str) -> Option<MemberHit> {
        // An ASCII name that has the query in order has its skeleton in order too.
        if name.is_ascii()
            && let Some(order) = &self.skeleton_order
        {
            if !order.within(name.as_bytes()) {
                return None;
            }
            if names::starts(name.as_bytes(), self.lower.as_bytes()) {
                return Some(MemberHit::Starts);
            }
        }
        let lower = name.to_lowercase();
        let plain = strip_marks(&lower);
        if lower.starts_with(&self.lower) || plain.starts_with(&self.lower) {
            return Some(MemberHit::Starts);
        }
        let skeleton = skeleton(&plain);
        if skeleton.starts_with(&self.skeleton) {
            return Some(MemberHit::Alike);
        }
        (fuzzy(&self.lower, &plain) || fuzzy(&self.skeleton, &skeleton)).then_some(MemberHit::Loose)
    }
}

/// The `User` row of module 927659: the server nickname, else outside a server the friend nickname
/// (`RelationshipStore.getNickname`), else `getName` (the global name, else the username, else `???`).
pub fn user_row_name(
    user: &User,
    server_nick: Option<&str>,
    friend_nick: Option<&str>,
    in_guild: bool,
) -> String {
    server_nick
        .or(if in_guild { None } else { friend_nick })
        .map(str::to_owned)
        .unwrap_or_else(|| {
            [user.global_name.as_deref(), Some(user.username.as_str())]
                .into_iter()
                .flatten()
                .find(|name| !name.is_empty())
                .unwrap_or("???")
                .to_owned()
        })
}

/// The `User` row's secondary text: `getUserTag` with `mode: "username"`, the plain username.
pub fn user_row_tag(user: &User) -> &str {
    &user.username
}

/// A mention the list offers besides people and roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Global {
    Everyone,
    Here,
    /// `MENTION_GAME` (module 966382), offered while "Show games in autocomplete results" is on.
    Game,
    /// `MENTION_TIMESTAMP` (module 966382), always offered.
    Time,
    /// `AtSomeone` plugin (`@someone`).
    Someone,
}

impl Global {
    pub fn text(self) -> &'static str {
        match self {
            Self::Everyone => "@everyone",
            Self::Here => "@here",
            Self::Game => "@game",
            Self::Time => "@time",
            Self::Someone => "@someone",
        }
    }

    /// The word the query is matched against.
    fn word(self) -> &'static str {
        match self {
            Self::Everyone => "everyone",
            Self::Here => "here",
            Self::Game => "game",
            Self::Time => "time",
            Self::Someone => "someone",
        }
    }

    /// The row's description: `MENTION_GAME` and `MENTION_TIMESTAMP` carry the strings `1kR88y` and `V6L3TV`.
    pub fn description(self) -> &'static str {
        match self {
            Self::Everyone => "Notify everyone who has permission to view this channel.",
            Self::Here => "Notify everyone online who has permission to view this channel.",
            Self::Game => "Mention a game",
            Self::Time => "Refer to a time dynamically in the viewer's time zone",
            Self::Someone => "Mention someone randomly.",
        }
    }
}

/// The `@game` and `@time` entries that follow `@everyone` and `@here` (`queryGuildMentionResults` of module 997625,
/// helper `S`): each shows when the query matches its word and the list is not full (an empty query always shows
/// them), and `@game` only while the games setting is on. `total` is how many rows the list already holds.
pub fn extra_globals(query: &str, total: usize, games_enabled: bool) -> Vec<Global> {
    extra_globals_with(query, total, games_enabled, false)
}

/// Variant of [`extra_globals`] that also appends `@someone` when `AtSomeone` is enabled.
pub fn extra_globals_with(
    query: &str,
    total: usize,
    games_enabled: bool,
    at_someone_enabled: bool,
) -> Vec<Global> {
    let lower = query.to_lowercase();
    let mut out = Vec::new();
    let mut total = total;
    for global in [Global::Game, Global::Time, Global::Someone] {
        if global == Global::Game && !games_enabled {
            continue;
        }
        if global == Global::Someone && !at_someone_enabled {
            continue;
        }
        if ((total < LIMIT || lower.is_empty()) && fuzzy(&lower, global.word()))
            || lower == global.word()
        {
            out.push(global);
            total += 1;
        }
    }
    out
}

/// What the account may mention in this channel (`getOptions` for the normal composer).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MentionRules {
    /// `MENTION_EVERYONE` in the channel: @everyone, @here and every role, mentionable or not.
    pub everyone: bool,
    pub private: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mentions {
    /// Indexes into the candidate members given to `mention_results`.
    pub users: Vec<usize>,
    pub globals: Vec<Global>,
    /// Role ids, best match first.
    pub roles: Vec<Id>,
}

/// `queryMentionResults` after the people are chosen: roles the account may mention while room is left, then
/// `@everyone` and `@here`. `users` are the people already listed (at most ten).
pub fn mention_results(
    query: &str,
    users: Vec<usize>,
    guild: Option<&Guild>,
    rules: MentionRules,
) -> Mentions {
    let mut total = users.len();
    let lower = query.to_lowercase();
    let mut roles = Vec::new();
    if total < LIMIT
        && let Some(guild) = guild
    {
        let mut listed: Vec<(Id, &str, i64)> = guild
            .roles
            .iter()
            .filter(|(id, _)| **id != guild.id)
            .filter(|(id, _)| {
                let info = guild.role_info.get(id).copied().unwrap_or_default();
                (info.mentionable || rules.everyone) && !is_managed_everyone(guild, **id)
            })
            .filter(|(_, name)| fuzzy(&lower, &name.to_lowercase()))
            .map(|(id, name)| {
                let position = guild.role_info.get(id).map_or(0, |info| info.position);
                (*id, name.as_str(), position)
            })
            .collect();
        // `getSortedRoles`: the highest role first.
        listed.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
        let names: Vec<&str> = listed.iter().map(|(_, name, _)| *name).collect();
        roles = match_sort(&names, query)
            .into_iter()
            .take(LIMIT - total)
            .map(|index| listed[index].0)
            .collect();
        total += roles.len();
    }
    let mut globals = Vec::new();
    if !rules.private && rules.everyone {
        for global in [Global::Everyone, Global::Here] {
            if total < LIMIT && fuzzy(&lower, global.word()) {
                globals.push(global);
                total += 1;
            }
        }
    }
    Mentions {
        users,
        globals,
        roles,
    }
}

fn is_managed_everyone(guild: &Guild, role: Id) -> bool {
    role == guild.id
}

/// Whether a member can see the channel (`VIEW_CHANNEL` for them), the filter `queryChannelUsers` applies.
pub fn member_can_view(guild: &Guild, channel: &Channel, member: &Member) -> bool {
    permissions::member_channel_permissions(guild, channel, member.user.id, &member.roles)
        & (VIEW_CHANNEL | ADMINISTRATOR)
        != 0
}

/// The channels `#` lists, scored as `queryChannels` does.
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelHit {
    pub id: Id,
    pub name: String,
    pub kind: HitKind,
    pub parent: Option<Id>,
    pub score: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitKind {
    Text,
    Voice,
    Thread,
    Other,
}

/// `queryChannelResults` for the text list (`voice` false) or the `#!` voice list, best score first and the sidebar
/// order among equals.
pub fn channel_results(
    guild: &Guild,
    query: &str,
    voice: bool,
    me: Option<Id>,
    visible: impl Fn(&Channel) -> bool,
) -> Vec<ChannelHit> {
    let whole = TextQuery::new(query);
    let parts: Vec<TextQuery> = query
        .split(' ')
        .filter(|part| !part.is_empty())
        .map(TextQuery::new)
        .collect();
    // `a b` also matches `a-b`.
    let joined_words = whole.lower.replace(' ', "-");
    let mut hits = Vec::new();
    let mut positions = HashMap::new();
    for channel in &guild.channels {
        positions.entry(channel.id).or_insert(channel.position);
    }
    let mut ordered: Vec<&Channel> = guild.channels.iter().collect();
    ordered.sort_by_cached_key(|channel| channel_order(&positions, channel));
    let score_of = |name: &str| -> f64 {
        if parts.len() <= 1 {
            return f64::from(whole.score(name));
        }
        // Several words: each must match.
        if name.to_lowercase().contains(&joined_words) {
            return 7.;
        }
        f64::from(parts.iter().map(|part| part.score(name)).min().unwrap_or(0))
    };
    for channel in ordered {
        let kind = match channel.kind {
            ChannelKind::Text => HitKind::Text,
            ChannelKind::Voice => HitKind::Voice,
            ChannelKind::Other(5 | 15 | 16) => HitKind::Text,
            ChannelKind::Other(13) => HitKind::Voice,
            _ => continue,
        };
        if (kind == HitKind::Voice) != voice || !visible(channel) {
            continue;
        }
        let mut score = score_of(&channel.name);
        if score == 0. {
            continue;
        }
        if !voice && kind == HitKind::Voice {
            score = (score - 1.).max(0.5);
        }
        hits.push(ChannelHit {
            id: channel.id,
            name: channel.name.clone(),
            kind,
            parent: channel.parent_id,
            score,
        });
    }
    if !voice {
        // `computeAllActiveJoinedThreads`: only threads the account is in and that are not archived.
        let mut threads: Vec<&Thread> = guild
            .threads
            .iter()
            // A thread you started is one you are in, whether or not READY listed the membership.
            .filter(|thread| {
                (thread.joined || (thread.owner_id.is_some() && thread.owner_id == me))
                    && !thread.archived
            })
            .collect();
        threads.sort_by_key(|thread| thread.id);
        for thread in threads {
            let parent_visible = guild
                .channels
                .iter()
                .find(|channel| channel.id == thread.parent_id)
                .is_none_or(&visible);
            let score = score_of(&thread.name);
            if score == 0. || !parent_visible {
                continue;
            }
            hits.push(ChannelHit {
                id: thread.id,
                name: thread.name.clone(),
                kind: HitKind::Thread,
                parent: Some(thread.parent_id),
                score,
            });
        }
    }
    hits.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    hits
}

/// The sidebar order of channels: by parent category's position, then voice after text, then position.
fn channel_order(positions: &HashMap<Id, i64>, channel: &Channel) -> (i64, i64, i64, Id) {
    match channel.parent_id {
        None if channel.kind == ChannelKind::Category => {
            ((channel.position + 1) * 1000, 0, 0, channel.id)
        }
        None => (channel.position, 0, 0, channel.id),
        Some(parent) => {
            let parent_position = positions.get(&parent).copied().unwrap_or(0);
            let voice = i64::from(matches!(
                channel.kind,
                ChannelKind::Voice | ChannelKind::Other(13)
            ));
            (
                (parent_position + 1) * 1000,
                voice,
                channel.position,
                channel.id,
            )
        }
    }
}

/// A query as the emoji list compares names with it.
pub struct EmojiQuery {
    lower: String,
    /// `lower` without spaces and underscores.
    joined: String,
    /// `joined` in a name without its underscores.
    piece: Option<Within>,
}

impl EmojiQuery {
    pub fn new(query: &str) -> Self {
        let lower = query.to_lowercase();
        let joined: String = lower.chars().filter(|c| !matches!(c, ' ' | '_')).collect();
        Self {
            piece: Within::new(&joined, [b'_'; 3]),
            joined,
            lower,
        }
    }

    /// Whether an emoji name matches the way the list filters: spaces and underscores dropped, then contained.
    pub fn matches(&self, name: &str) -> bool {
        match &self.piece {
            Some(piece) if name.is_ascii() => piece.find(name.as_bytes()).is_some(),
            _ => name.to_lowercase().replace('_', "").contains(&self.joined),
        }
    }

    /// `getSearchResultsOrder`'s score of an emoji name: 1, +4 for an exact name, +2 for a whole word, +1 for a
    /// prefix, times the usage score when it is above 100.
    pub fn score(&self, name: &str, frecency: Option<f64>) -> f64 {
        let lower = if name.is_ascii() {
            Cow::Borrowed(name)
        } else {
            Cow::Owned(name.to_lowercase())
        };
        let mut score = 1.;
        if names::starts(lower.as_bytes(), self.lower.as_bytes()) {
            score += 1.;
            if lower.len() == self.lower.len() {
                score += 4.;
            }
        }
        if word_match(&lower, &self.lower, true) || word_match(name, &self.lower, false) {
            score += 2.;
        }
        if let Some(used) = frecency {
            score *= (used / 100.).max(1.);
        }
        score
    }
}

/// `(^|_|[A-Z])query s?([A-Z]|_|$)` tested on the name, or with `in_lower` on the name in lower case, which one in
/// ASCII need not be.
fn word_match(name: &str, query: &str, in_lower: bool) -> bool {
    let (name, query) = (name.as_bytes(), query.as_bytes());
    if query.is_empty() {
        return false;
    }
    let edge = |byte: u8| byte == b'_' || (!in_lower && byte.is_ascii_uppercase());
    let closes = |at: usize| name.get(at).is_none_or(|byte| edge(*byte));
    let is_s = |byte: &u8| *byte == b's' || (in_lower && *byte == b'S');
    (0..=name.len().saturating_sub(query.len())).any(|at| {
        let after = at + query.len();
        let found = if in_lower {
            names::starts(&name[at..], query)
        } else {
            name[at..].starts_with(query)
        };
        found
            && (at == 0 || edge(name[at - 1]))
            && (closes(after) || (name.get(after).is_some_and(is_s) && closes(after + 1)))
    })
}

/// The markup of a user mention.
pub fn user_markup(user: Id) -> String {
    format!("<@{user}>")
}

pub fn role_markup(role: Id) -> String {
    format!("<@&{role}>")
}

pub fn channel_markup(channel: Id) -> String {
    format!("<#{channel}>")
}

/// `<:name:id>` or `<a:name:id>`; a unicode emoji goes in as itself.
pub fn custom_emoji_markup(name: &str, id: Id, animated: bool) -> String {
    format!("<{}:{name}:{id}>", if animated { "a" } else { "" })
}

/// The text of a pasted or typed `:name:` that a unicode emoji list entry stands for.
pub fn unicode_markup(surrogates: &str) -> String {
    surrogates.to_owned()
}

/// Replaces `start..end` of `text` by `insert` and a space after it (the official adds one unless told not to), and
/// the caret's new place.
pub fn insert_at(text: &str, start: usize, end: usize, insert: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len() + insert.len() + 1);
    out.push_str(&text[..start]);
    out.push_str(insert);
    out.push(' ');
    let caret = out.len();
    out.push_str(&text[end..]);
    (out, caret)
}

#[cfg(test)]
mod tests {
    #[test]
    fn game_and_time_rows_follow_the_query_and_the_setting() {
        assert_eq!(extra_globals("", 0, true), [Global::Game, Global::Time]);
        assert_eq!(extra_globals("", 0, false), [Global::Time]);
        assert_eq!(extra_globals("gam", 0, true), [Global::Game]);
        assert!(extra_globals("zzz", 0, true).is_empty());
        // A full list only takes an exact word.
        assert!(extra_globals("gam", LIMIT, true).is_empty());
        assert_eq!(extra_globals("game", LIMIT, true), [Global::Game]);
        assert_eq!(
            extra_globals_with("some", 0, false, true),
            [Global::Someone]
        );
        assert!(extra_globals_with("some", 0, false, false).is_empty());
    }

    use super::*;

    fn user(id: Id, name: &str, global: Option<&str>) -> User {
        User {
            id,
            username: name.to_owned(),
            global_name: global.map(str::to_owned),
            ..User::default()
        }
    }

    #[test]
    fn the_word_before_the_caret_picks_the_list() {
        let found = detect("hi @Lor", 7, false).unwrap();
        assert_eq!(
            (found.kind, found.query.as_str(), found.start),
            (Kind::Mention, "lor", 3)
        );
        assert_eq!(detect("see #gen", 8, false).unwrap().kind, Kind::Channel);
        assert_eq!(detect("see #gen", 8, true), None);
        assert_eq!(detect("#!vo", 4, false).unwrap().kind, Kind::VoiceChannel);
        assert_eq!(detect(":s", 2, false), None, "emoji need two characters");
        assert_eq!(detect("x :sm", 5, false).unwrap().query, "sm");
        assert_eq!(
            detect("a:sm", 4, false),
            None,
            "the sentinel starts the word"
        );
        assert_eq!(detect("@a b", 4, false), None, "a space ends the word");
        assert_eq!(
            detect("@abc", 2, false).unwrap().query,
            "a",
            "only what is before the caret"
        );
    }

    #[test]
    fn a_slash_at_the_start_of_the_message_is_a_command() {
        assert_eq!(detect("/shr", 4, false).unwrap().kind, Kind::Command);
        assert_eq!(detect("/shr", 4, false).unwrap().query, "shr");
        assert_eq!(detect("/me hi @lo", 10, false).unwrap().kind, Kind::Mention);
        assert_eq!(detect("/me hi", 6, false).unwrap().query, "me hi");
        assert_eq!(detect("a /shr", 6, false), None);
        let react = detect("+:thu", 5, false).unwrap();
        assert_eq!(
            (react.kind, react.query.as_str(), react.start),
            (Kind::Reaction, "thu", 0)
        );
        assert_eq!(detect("+:", 2, true).unwrap().kind, Kind::Reaction);
        assert_eq!(
            detect("hi +:thu", 8, false),
            None,
            "only the first word reacts"
        );
        assert_eq!(detect("++:thu", 6, false), None);
    }

    #[test]
    fn fuzzy_needs_the_characters_in_order() {
        assert!(fuzzy("lrn", "lorean"));
        assert!(!fuzzy("nrl", "lorean"));
        assert!(fuzzy("", "x"));
        assert!(!fuzzy("abcd", "abc"));
        assert!(!fuzzy("abc", "abd"), "equal lengths must be equal");
    }

    #[test]
    fn text_scores_are_ten_seven_five_three_one() {
        assert_eq!(TextQuery::new("general").score("General"), 10);
        assert_eq!(TextQuery::new("gen").score("General Chat"), 7);
        assert_eq!(TextQuery::new("gen").score("the general"), 5);
        assert_eq!(TextQuery::new("eral gen").score("gen eral"), 3);
        assert_eq!(TextQuery::new("gen").score("gxexn"), 1);
    }

    #[test]
    fn members_rank_prefix_matches_before_loose_ones_and_keep_their_order() {
        let people = [
            user(1, "zed", Some("Lorean")),
            user(2, "xyz", None),
            user(3, "lorean", None),
            user(4, "alore_n", None),
        ];
        let refs: Vec<(&User, Option<&str>)> = people.iter().map(|user| (user, None)).collect();
        let ranked = rank_members("lor", &refs, 10);
        let order: Vec<usize> = ranked.iter().map(|r| r.index).collect();
        assert_eq!(
            order,
            vec![0, 2, 3],
            "prefix first in member order, then the fuzzy one"
        );
        assert_eq!(ranked[0].score, 10_000);
        assert_eq!(ranked[2].score, 1_000);
        assert_eq!(rank_members("lor", &refs, 1).len(), 1);
    }

    #[test]
    fn a_nickname_and_an_id_count_as_prefixes() {
        let people = [user(1234, "a", None), user(2, "b", None)];
        let refs = [(&people[0], None), (&people[1], Some("Zorro"))];
        assert_eq!(rank_members("zor", &refs, 10)[0].index, 1);
        assert_eq!(rank_members("1234", &refs, 10)[0].index, 0);
    }

    #[test]
    fn a_friend_nickname_finds_the_recipient_as_do_their_own_names() {
        // A group DM: `queryChannelUsers` passes each recipient's friend nickname as the name to rank by.
        let people = [
            user(1, "the_robloxian", Some("Greg Murfen")),
            user(2, "jacobsen", None),
            user(3, "someone", Some("Other")),
        ];
        let refs = [
            (&people[0], Some("jacob p")),
            (&people[1], None),
            (&people[2], None),
        ];
        let order = |query: &str| -> Vec<usize> {
            rank_members(query, &refs, LIMIT)
                .into_iter()
                .map(|ranked| ranked.index)
                .collect()
        };
        // The friend nickname and the username both start with the query: equal scores keep the given order.
        assert_eq!(order("jacob"), vec![0, 1]);
        assert_eq!(order("jacob p"), vec![0]);
        assert_eq!(order("greg"), vec![0], "the global display name");
        assert_eq!(order("the_rob"), vec![0], "the username");
        assert_eq!(order("oth"), vec![2]);
        // Without the friend nickname nobody named jacob p is found.
        let plain: Vec<(&User, Option<&str>)> = people.iter().map(|user| (user, None)).collect();
        assert!(
            rank_members("jacob p", &plain, LIMIT).is_empty(),
            "the friend nickname is what matches"
        );
    }

    #[test]
    fn a_server_nickname_ranks_like_the_other_names_and_prefixes_beat_loose_matches() {
        let people = [
            user(1, "jxaxcxoxb", None),
            user(2, "alpha", Some("Beta")),
            user(3, "gamma", None),
        ];
        let refs = [
            (&people[0], None),
            (&people[1], None),
            (&people[2], Some("Jacob the Nick")),
        ];
        let ranked = rank_members("jacob", &refs, LIMIT);
        let order: Vec<usize> = ranked.iter().map(|ranked| ranked.index).collect();
        assert_eq!(order, vec![2, 0], "the nickname prefix before the fuzzy username");
        assert_eq!(ranked[0].score, 10_000);
        assert_eq!(ranked[1].score, 1_000);
    }

    #[test]
    fn the_user_row_shows_the_friend_nickname_outside_a_server_and_the_username_beside_it() {
        let greg = user(1, "the_robloxian", Some("Greg Murfen"));
        // A DM or group DM: the friend nickname, with the username as the secondary text.
        assert_eq!(user_row_name(&greg, None, Some("jacob p"), false), "jacob p");
        assert_eq!(user_row_tag(&greg), "the_robloxian");
        // A server: the server nickname, else the global name; the friend nickname is not used there.
        assert_eq!(
            user_row_name(&greg, Some("Server Nick"), Some("jacob p"), true),
            "Server Nick"
        );
        assert_eq!(user_row_name(&greg, None, Some("jacob p"), true), "Greg Murfen");
        // Without nicknames: the global name, else the username.
        assert_eq!(user_row_name(&greg, None, None, false), "Greg Murfen");
        let plain = user(2, "plain", Some(""));
        assert_eq!(user_row_name(&plain, None, None, false), "plain");
        assert_eq!(user_row_name(&user(3, "", None), None, None, false), "???");
    }

    #[test]
    fn accents_and_lookalikes_match_their_plain_letters() {
        let people = [user(1, "Émile", None), user(2, "b0b", None)];
        let refs: Vec<(&User, Option<&str>)> = people.iter().map(|user| (user, None)).collect();
        assert_eq!(rank_members("emi", &refs, 10)[0].index, 0);
        assert_eq!(rank_members("bob", &refs, 10)[0].index, 1);
    }

    #[test]
    fn match_sort_ranks_equal_then_prefix_then_word_then_contains() {
        let names = ["my mods", "mods", "modern", "Moderators", "zzz"];
        let order = match_sort(&names, "mod");
        assert_eq!(
            order,
            vec![3, 2, 1, 0],
            "starts-with by name, then the word-start"
        );
        assert_eq!(match_sort(&names, "mods")[0], 1);
        assert!(match_sort(&names, "q").is_empty());
    }

    #[test]
    fn emoji_scores_follow_exact_word_and_prefix() {
        assert_eq!(EmojiQuery::new("smi").score("smile", None), 2.);
        assert_eq!(EmojiQuery::new("smile").score("smile", None), 1. + 4. + 2. + 1.);
        assert_eq!(EmojiQuery::new("smile").score("big_smile", None), 1. + 2.);
        assert_eq!(EmojiQuery::new("smi").score("kissing_smiling_eyes", None), 1.);
        assert_eq!(EmojiQuery::new("smi").score("smile", Some(300.)), 6.);
        assert!(EmojiQuery::new("smi").matches("kissing_smiling_eyes"));
        assert!(EmojiQuery::new("smile cat").matches("smile_cat"));
        assert!(!EmojiQuery::new("smi").matches("grin"));
    }

    #[test]
    fn insertion_replaces_the_word_and_adds_a_space() {
        let (text, caret) = insert_at("hi @lo there", 3, 6, "<@5>");
        assert_eq!(text, "hi <@5>  there");
        assert_eq!(caret, 8);
        let (text, caret) = insert_at(":smi", 0, 4, "😄");
        assert_eq!(text, "😄 ");
        assert_eq!(caret, text.len());
    }

    #[test]
    fn markup_is_the_official_one() {
        assert_eq!(user_markup(7), "<@7>");
        assert_eq!(role_markup(7), "<@&7>");
        assert_eq!(channel_markup(7), "<#7>");
        assert_eq!(custom_emoji_markup("wave", 9, false), "<:wave:9>");
        assert_eq!(custom_emoji_markup("wave", 9, true), "<a:wave:9>");
    }

    fn guild() -> Guild {
        let mut stores = crate::Stores::default();
        stores.dispatch(
            "READY",
            &serde_json::json!({
                "user": {"id": "5", "username": "me"},
                "guilds": [{
                    "id": "100",
                    "properties": {"name": "g", "owner_id": "5"},
                    "roles": [
                        {"id": "100", "name": "@everyone", "permissions": "1024", "position": 0},
                        {"id": "200", "name": "mods", "permissions": "0", "position": 2, "mentionable": true},
                        {"id": "300", "name": "hidden", "permissions": "0", "position": 1, "mentionable": false}
                    ],
                    "channels": [
                        {"id": "1", "type": 4, "name": "Text Channels", "position": 0},
                        {"id": "2", "type": 0, "name": "general", "position": 0, "parent_id": "1"},
                        {"id": "3", "type": 2, "name": "General", "position": 1, "parent_id": "1"},
                        {"id": "4", "type": 0, "name": "random", "position": 1, "parent_id": "1"}
                    ],
                    "threads": [
                        {"id": "20", "type": 11, "parent_id": "2", "name": "old thread", "thread_metadata": {"archived": true}},
                        {"id": "10", "type": 11, "parent_id": "2", "name": "new thread", "thread_metadata": {"archived": false}, "member": {}}
                    ]
                }]
            }),
        );
        stores.guilds.remove(0)
    }

    #[test]
    fn roles_show_when_mentionable_or_when_the_account_can_mention_everyone() {
        let guild = guild();
        let rules = |everyone| MentionRules {
            everyone,
            private: false,
        };
        let none = mention_results("", Vec::new(), Some(&guild), rules(false));
        assert_eq!(none.roles, vec![200], "only the mentionable role");
        assert!(
            none.globals.is_empty(),
            "no @everyone without the permission"
        );
        let all = mention_results("", Vec::new(), Some(&guild), rules(true));
        assert_eq!(all.roles, vec![300, 200], "alphabetical on an empty query");
        assert_eq!(all.globals, vec![Global::Everyone, Global::Here]);
        let here = mention_results("he", Vec::new(), Some(&guild), rules(true));
        assert_eq!(here.globals, vec![Global::Here]);
        assert_eq!(here.roles, vec![300]);
        let dm = mention_results(
            "",
            Vec::new(),
            None,
            MentionRules {
                everyone: true,
                private: true,
            },
        );
        assert!(dm.globals.is_empty() && dm.roles.is_empty());
    }

    #[test]
    fn a_full_list_of_people_leaves_no_room_for_roles() {
        let guild = guild();
        let people: Vec<User> = (0..12).map(|n| user(n + 1, "ann", None)).collect();
        let refs: Vec<(&User, Option<&str>)> = people.iter().map(|user| (user, None)).collect();
        let users = rank_members("", &refs, LIMIT)
            .into_iter()
            .map(|r| r.index)
            .collect();
        let found = mention_results(
            "",
            users,
            Some(&guild),
            MentionRules {
                everyone: true,
                private: false,
            },
        );
        assert_eq!(found.users.len(), 10);
        assert!(found.roles.is_empty() && found.globals.is_empty());
    }

    #[test]
    fn channels_list_text_then_threads_in_sidebar_order() {
        let guild = guild();
        let found = channel_results(&guild, "", false, None, |_| true);
        let names: Vec<&str> = found.iter().map(|hit| hit.name.as_str()).collect();
        assert_eq!(names, vec!["general", "random", "new thread"]);
        let voice = channel_results(&guild, "", true, None, |_| true);
        assert_eq!(voice.len(), 1);
        assert_eq!(voice[0].name, "General");
        let filtered = channel_results(&guild, "ran", false, None, |_| true);
        assert_eq!(filtered[0].name, "random");
        let hidden = channel_results(&guild, "", false, None, |channel| channel.id != 2);
        assert!(
            hidden
                .iter()
                .all(|hit| hit.name != "general" && hit.parent != Some(2))
        );
    }
}
