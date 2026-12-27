//! The plain way to compare names, as `names`, `autocomplete` and `stickers` must do it whatever they do to be quick:
//! each function here makes its lower-case, unmarked and skeleton copies anew and compares those. The tests hold the
//! two against each other.

use super::Person;
use crate::autocomplete::Ranked;
use crate::confusables::SKELETON;
use crate::{Channel, ChannelKind, Guild, Id, Stores, User};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;

pub fn strip_marks(text: &str) -> String {
    text.nfd()
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .nfc()
        .collect()
}

pub fn skeleton(text: &str) -> String {
    let mut mapped = String::with_capacity(text.len());
    for c in text.nfd() {
        match SKELETON.binary_search_by(|(key, _)| key.cmp(&c)) {
            Ok(index) => mapped.push_str(SKELETON[index].1),
            Err(_) => mapped.push(c),
        }
    }
    mapped.nfd().collect::<String>().to_lowercase()
}

pub fn fuzzy(query: &str, text: &str) -> bool {
    // Of two texts of one length only the same one has every character in order.
    let mut rest = text.chars();
    query
        .chars()
        .all(|wanted| rest.by_ref().any(|found| found == wanted))
}

pub fn text_score(text: &str, query_lower: &str, allow_fuzzy: bool) -> u32 {
    let lower = text.to_lowercase();
    if lower.starts_with(query_lower) {
        return if lower == query_lower { 10 } else { 7 };
    }
    if lower.contains(query_lower) {
        return 5;
    }
    if query_lower
        .split([',', ' '])
        .all(|part| part.is_empty() || lower.contains(part))
    {
        return 3;
    }
    if allow_fuzzy && fuzzy(query_lower, text) {
        return 1;
    }
    0
}

pub fn match_rank(value: &str, query: &str) -> f64 {
    let (value, query) = (strip_marks(value), strip_marks(query));
    if query.chars().count() > value.chars().count() {
        return 0.;
    }
    if value == query {
        return 7.;
    }
    let (value, query) = (value.to_lowercase(), query.to_lowercase());
    if value == query {
        return 6.;
    }
    if value.starts_with(&query) {
        return 5.;
    }
    if value.contains(&format!(" {query}")) {
        return 4.;
    }
    if value.contains(&query) {
        return 3.;
    }
    if query.chars().count() == 1 {
        return 0.;
    }
    let acronym: String = value
        .split(' ')
        .flat_map(|word| word.split('-'))
        .filter_map(|part| part.chars().next())
        .collect();
    if acronym.contains(&query) {
        return 2.;
    }
    let (value, query): (Vec<char>, Vec<char>) = (value.chars().collect(), query.chars().collect());
    let (mut hits, mut at, mut first) = (0, 0, None);
    for wanted in &query {
        match value[at..].iter().position(|c| c == wanted) {
            Some(offset) => {
                hits += 1;
                first.get_or_insert(at + offset);
                at += offset + 1;
            }
            None => return 0.,
        }
    }
    let spread = at - first.unwrap_or(0);
    1. + (1. / spread as f64) * (hits as f64 / query.len() as f64)
}

pub fn match_sort(names: &[&str], query: &str) -> Vec<usize> {
    let mut ranked: Vec<(f64, usize)> = names
        .iter()
        .enumerate()
        .map(|(index, name)| (match_rank(name, query), index))
        .filter(|(rank, _)| *rank >= 1.)
        .collect();
    ranked.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                names[a.1]
                    .to_lowercase()
                    .cmp(&names[b.1].to_lowercase())
                    .then_with(|| names[a.1].cmp(names[b.1]))
            })
    });
    ranked.into_iter().map(|(_, index)| index).collect()
}

pub fn rank_members(query: &str, members: &[(&User, Option<&str>)], limit: usize) -> Vec<Ranked> {
    let wanted = query.to_lowercase();
    let wanted_skeleton = skeleton(&wanted);
    let starts =
        |text: &str, wanted: &str| text.chars().take(wanted.chars().count()).eq(wanted.chars());
    let (mut exact, mut loose, mut loose_count) = (Vec::new(), Vec::new(), 0);
    for (index, (user, nick)) in members.iter().enumerate() {
        let nick = nick.map(str::to_lowercase);
        let global = user.global_name.as_ref().map(|name| name.to_lowercase());
        let name = user.username.to_lowercase();
        let name_plain = strip_marks(&name);
        let name_skeleton = skeleton(&name_plain);
        let nick_forms = nick.as_deref().map(|text| {
            let plain = strip_marks(text);
            let skel = skeleton(&plain);
            (plain, skel)
        });
        let global_forms = global.as_deref().map(|text| {
            let plain = strip_marks(text);
            let skel = skeleton(&plain);
            (plain, skel)
        });
        let hit = |plain_or_skeleton: bool| {
            let pick = |forms: &Option<(String, String)>| {
                forms.as_ref().map(|(plain, skel)| {
                    if plain_or_skeleton {
                        plain.clone()
                    } else {
                        skel.clone()
                    }
                })
            };
            let target = if plain_or_skeleton {
                &wanted
            } else {
                &wanted_skeleton
            };
            let own = if plain_or_skeleton {
                [Some(name.clone()), Some(name_plain.clone())]
            } else {
                [Some(name_skeleton.clone()), None]
            };
            own.into_iter()
                .flatten()
                .chain(pick(&nick_forms))
                .chain(pick(&global_forms))
                .chain(if plain_or_skeleton {
                    nick.clone().into_iter().chain(global.clone()).collect()
                } else {
                    Vec::new()
                })
                .any(|text| starts(&text, target))
        };
        let score = if query == user.id.to_string() || hit(true) {
            Some(true)
        } else if hit(false) {
            Some(false)
        } else if loose_count < 50
            && (fuzzy(&wanted, &name_plain)
                || fuzzy(&wanted_skeleton, &name_skeleton)
                || nick_forms.as_ref().is_some_and(|(plain, skel)| {
                    fuzzy(&wanted, plain) || fuzzy(&wanted_skeleton, skel)
                })
                || global_forms.as_ref().is_some_and(|(plain, skel)| {
                    fuzzy(&wanted, plain) || fuzzy(&wanted_skeleton, skel)
                }))
        {
            loose_count += 1;
            None
        } else {
            continue;
        };
        match score {
            Some(true) => exact.push(Ranked {
                index,
                score: 10_000,
            }),
            Some(false) => exact.push(Ranked {
                index,
                score: 1_000,
            }),
            None => loose.push(Ranked {
                index,
                score: 1_000,
            }),
        }
    }
    // Equal scores keep their order: the official comparator never separates them.
    exact.sort_by_key(|a| std::cmp::Reverse(a.score));
    if exact.len() < limit {
        loose.sort_by_key(|a| std::cmp::Reverse(a.score));
        exact.extend(loose.into_iter().take(limit - exact.len()));
    }
    exact.truncate(limit);
    exact
}

pub fn emoji_score(name: &str, query: &str, frecency: Option<f64>) -> f64 {
    let wanted = query.to_lowercase();
    let lower = name.to_lowercase();
    let mut score = 1.;
    if lower == wanted {
        score += 4.;
    }
    if word_match(&lower, &wanted) || word_match(name, &wanted) {
        score += 2.;
    }
    if lower.starts_with(&wanted) {
        score += 1.;
    }
    if let Some(used) = frecency {
        score *= (used / 100.).max(1.);
    }
    score
}

fn word_match(name: &str, query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    let chars: Vec<char> = name.chars().collect();
    let wanted: Vec<char> = query.chars().collect();
    (0..chars.len()).any(|at| {
        if chars[at..].len() < wanted.len() || chars[at..at + wanted.len()] != wanted[..] {
            return false;
        }
        let opens = at == 0 || chars[at - 1] == '_' || chars[at - 1].is_ascii_uppercase();
        let after = at + wanted.len();
        let closes = |index: usize| {
            index == chars.len() || chars[index] == '_' || chars[index].is_ascii_uppercase()
        };
        opens && (closes(after) || (chars.get(after) == Some(&'s') && closes(after + 1)))
    })
}

pub fn emoji_matches(name: &str, query: &str) -> bool {
    let wanted: String = query
        .to_lowercase()
        .chars()
        .filter(|c| *c != ' ' && *c != '_')
        .collect();
    name.to_lowercase().replace('_', "").contains(&wanted)
}

pub fn fold_text(text: &str) -> String {
    // A plain name, which most are, has no marks to take off.
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    strip_marks(text).to_lowercase()
}

fn strip_separators(text: &str) -> String {
    text.chars()
        .filter(|ch| !matches!(ch, ' ' | '-' | '_'))
        .collect()
}

pub fn score_string(query: &str, candidate: &str) -> f64 {
    let q = fold_text(query);
    let c = fold_text(candidate);
    if q.is_empty() || c.is_empty() {
        return 0.0;
    }
    if c == q {
        return 10.0;
    }
    if c.starts_with(&q) {
        return 9.0;
    }
    let q_s = strip_separators(&q);
    let c_s = strip_separators(&c);
    if !q_s.is_empty() && c_s.starts_with(&q_s) {
        return 8.0;
    }
    if c.contains(&q) {
        return 7.0;
    }
    if !q_s.is_empty() && c_s.contains(&q_s) {
        return 6.0;
    }
    let q_len = q.chars().count() as f64;
    let c_len = c.chars().count().max(1) as f64;
    if fuzzy(&q, &c) {
        return 5.0 * (q_len / c_len);
    }
    if !q_s.is_empty() && fuzzy(&q_s, &c_s) {
        let qs_len = q_s.chars().count() as f64;
        let cs_len = c_s.chars().count().max(1) as f64;
        return 4.0 * (qs_len / cs_len);
    }
    0.0
}

pub struct UserQuery {
    folded: String,
    stripped: String,
    skeleton: String,
}

impl UserQuery {
    pub fn new(query: &str) -> Self {
        let folded = fold_text(query);
        Self {
            stripped: strip_separators(&folded),
            skeleton: skeleton(&folded),
            folded,
        }
    }
}

pub fn score_user_candidate(query: &UserQuery, name: &str) -> f64 {
    let query_folded = query.folded.as_str();
    let query_stripped = query.stripped.as_str();
    let query_skel = query.skeleton.as_str();
    if name.is_empty() || query_folded.is_empty() {
        return 0.0;
    }
    let c = fold_text(name);
    if c.is_empty() {
        return 0.0;
    }
    let c_s = strip_separators(&c);
    if c.starts_with(query_folded)
        || (!query_stripped.is_empty() && c_s.starts_with(query_stripped))
    {
        return 10.0;
    }
    if c.contains(query_folded) || (!query_stripped.is_empty() && c_s.contains(query_stripped)) {
        return 5.0;
    }
    if fuzzy(query_folded, &c)
        || (!query_stripped.is_empty() && fuzzy(query_stripped, &c_s))
        || (!query_skel.is_empty() && fuzzy(query_skel, &skeleton(&c)))
    {
        return 1.0;
    }
    0.0
}

fn match_user_names<'a>(
    user: &'a User,
    friend_nickname: Option<&'a str>,
    guild_nicknames: &[&'a str],
    query: &UserQuery,
) -> Option<(&'a str, f64)> {
    if query.folded.is_empty() {
        return None;
    }

    let mut best_name: Option<&'a str> = None;
    let mut best_score = 0.0;
    let base_candidates = [
        Some(user.username.as_str()),
        friend_nickname,
        user.global_name.as_deref(),
    ];
    for candidate in base_candidates
        .into_iter()
        .flatten()
        .chain(guild_nicknames.iter().copied())
    {
        let tier = score_user_candidate(query, candidate);
        if tier > best_score {
            best_score = tier;
            best_name = Some(candidate);
        }
    }
    best_name.map(|name| (name, best_score))
}

struct IndexedUser<'a> {
    user: &'a User,
    is_friend: bool,
    friend_nickname: Option<&'a str>,
    dm_channel_id: Option<Id>,
    guild_nicknames: Vec<(Id, &'a str)>,
    in_current_guild: bool,
}

fn collect_indexed_users(stores: &Stores, current_guild: Option<Id>) -> Vec<IndexedUser<'_>> {
    let me_id = stores.current_user.as_ref().map(|me| me.id);
    let mut member_users: HashMap<Id, &User> = HashMap::new();
    let mut guild_nicks: HashMap<Id, Vec<(Id, &str)>> = HashMap::new();
    let mut current_guild_members: HashSet<Id> = HashSet::new();

    for guild in &stores.guilds {
        for member in stores.members.of(guild.id) {
            let uid = member.user.id;
            member_users.entry(uid).or_insert(&member.user);
            if Some(guild.id) == current_guild {
                current_guild_members.insert(uid);
            }
            if let Some(nick) = member.nick.as_deref().filter(|nick| !nick.is_empty()) {
                let nicks = guild_nicks.entry(uid).or_default();
                if !nicks.iter().any(|(_, existing)| *existing == nick) {
                    nicks.push((guild.id, nick));
                }
            }
        }
    }

    let mut dm_by_user: HashMap<Id, Id> = HashMap::new();
    for dm in &stores.private_channels {
        if dm.kind == 1 && dm.recipients.len() == 1 {
            dm_by_user.entry(dm.recipients[0]).or_insert(dm.id);
        }
    }

    let mut all_ids: Vec<Id> = Vec::new();
    let mut seen: HashSet<Id> = HashSet::new();
    for &uid in stores
        .users
        .keys()
        .chain(stores.relationships.keys())
        .chain(member_users.keys())
        .chain(dm_by_user.keys())
    {
        if seen.insert(uid) {
            all_ids.push(uid);
        }
    }
    all_ids.sort_unstable();

    let mut indexed = Vec::new();
    for uid in all_ids {
        if Some(uid) == me_id {
            continue;
        }
        let rel = stores.relationships.get(&uid).copied();
        if rel == Some(2) || stores.is_ignored(uid) {
            continue;
        }
        let Some(user) = stores
            .users
            .get(&uid)
            .or_else(|| member_users.get(&uid).copied())
        else {
            continue;
        };
        indexed.push(IndexedUser {
            user,
            is_friend: rel == Some(1),
            friend_nickname: stores
                .relationship_nicknames
                .get(&uid)
                .map(String::as_str)
                .filter(|nick| !nick.is_empty()),
            dm_channel_id: dm_by_user.get(&uid).copied(),
            guild_nicknames: guild_nicks.remove(&uid).unwrap_or_default(),
            in_current_guild: current_guild_members.contains(&uid),
        });
    }
    indexed
}

/// How `channel_results` scores a channel's name.
pub fn channel_score(query: &str, name: &str) -> f64 {
    let lower = query.to_lowercase();
    let parts: Vec<&str> = query.split(' ').collect();
    let single = parts.len() == 1;
        let name_lower = name.to_lowercase();
        if single || parts.iter().filter(|part| !part.is_empty()).count() <= 1 {
            return f64::from(text_score(name, &lower, true));
        }
        // Several words: each must match; `a b` also matches `a-b`.
        let joined_words = lower.replace(' ', "-");
        if name_lower.contains(&joined_words) {
            return 7.;
        }
        let each: Vec<u32> = parts
            .iter()
            .filter(|part| !part.is_empty())
            .map(|part| text_score(name, &part.to_lowercase(), true))
            .collect();
        if each.iter().all(|score| *score > 0) {
            f64::from(*each.iter().min().unwrap_or(&0))
        } else {
            0.
        }
}

/// The order `channel_results` starts from.
pub fn ordered_channels(guild: &Guild) -> Vec<Id> {
    let mut ordered: Vec<&Channel> = guild.channels.iter().collect();
    ordered.sort_by_key(|channel| channel_order(guild, channel));
    ordered.into_iter().map(|channel| channel.id).collect()
}

fn channel_order(guild: &Guild, channel: &Channel) -> (i64, i64, i64, Id) {
    match channel.parent_id {
        None if channel.kind == ChannelKind::Category => {
            ((channel.position + 1) * 1000, 0, 0, channel.id)
        }
        None => (channel.position, 0, 0, channel.id),
        Some(parent) => {
            let parent_position = guild
                .channels
                .iter()
                .find(|candidate| candidate.id == parent)
                .map_or(0, |parent| parent.position);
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


/// How the quick switcher chose its people.
pub fn people<'a>(stores: &'a Stores, query: &str, only: Option<Id>, open: Option<Id>) -> Vec<Person<'a>> {
    let user_query = UserQuery::new(query);
    let mut people = Vec::new();
    for entry in collect_indexed_users(stores, open) {
        if only.is_some() && !entry.is_friend && !entry.in_current_guild {
            continue;
        }
        let id = entry.user.id;
        let matched = if query == id.to_string() {
            Some((Cow::Owned(id.to_string()), 10.))
        } else {
            let nicks: Vec<&str> = entry
                .guild_nicknames
                .iter()
                .filter(|(guild, _)| only.is_none() || Some(*guild) == only)
                .map(|(_, nick)| *nick)
                .collect();
            match_user_names(entry.user, entry.friend_nickname, &nicks, &user_query)
                .map(|(name, score)| (Cow::Borrowed(name), score))
        };
        if let Some((name, score)) = matched {
            people.push(Person {
                id,
                name,
                score,
                friend: entry.is_friend,
                dm: entry.dm_channel_id,
            });
        }
    }
    people
}

/// Everyone the quick switcher offers before anything is typed.
pub fn everyone(stores: &Stores, only: Option<Id>) -> Vec<(Id, bool)> {
    collect_indexed_users(stores, only)
        .iter()
        .filter(|entry| only.is_none() || entry.is_friend || entry.in_current_guild)
        .map(|entry| (entry.user.id, entry.is_friend))
        .collect()
}
