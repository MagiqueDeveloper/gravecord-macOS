//! What the search box suggests: `getAutocompletions` of module 224467 over the lists of module 53799, for the mode
//! the caret is in (`Gk` of module 822382, SearchAutocompleteStore 692986).
use super::tokens::{self, Answer, Filter, Kind, Token};
use crate::ui::Root;
use crate::ui::quickswitcher::{ChannelUse, can_view_guild_channel, can_view_guild_thread};
use dc_state::autocomplete::{fuzzy, skeleton};
use dc_state::names::{Best, fold, listed_people, writers};
use dc_state::{ChannelKind, Guild, Id, Thread, User, permissions};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Where a search looks (module 775427 `J`), which also names its text and its results.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Place {
    Guild(Id),
    /// One direct message or group.
    Dm(Id),
    /// Every direct message.
    Dms,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub(in crate::ui) enum Mode {
    #[default]
    Empty,
    /// The caret is at a filter that has no answer.
    Filter(Filter),
    /// `FILTER_ALL`: anywhere else in a text.
    All,
}

/// The mode, the plain text that is the suggestions' query, and what a chosen one takes the place of.
pub(super) fn mode_at(
    tokens: &[Token],
    caret: Option<usize>,
) -> (Mode, Option<Range<usize>>, Range<usize>) {
    if tokens.is_empty() {
        return (Mode::Empty, None, 0..0);
    }
    let holds = |at: usize| move |token: &Token| token.range.start <= at && at <= token.range.end;
    let Some(at) = caret.and_then(|caret| tokens.iter().position(holds(caret))) else {
        return (Mode::All, None, 0..0);
    };
    let after = tokens[at].range.end..tokens[at].range.end;
    let text = |at: usize| {
        let token = tokens.get(at).filter(|token| token.kind == Kind::Text);
        token.map(|token| token.range.clone())
    };
    match &tokens[at].kind {
        Kind::Filter(filter) => match text(at + 1) {
            Some(query) => (Mode::Filter(*filter), Some(query.clone()), query),
            None if matches!(tokens.get(at + 1).map(|next| &next.kind), Some(Kind::Answer(..))) => {
                (Mode::All, None, after)
            }
            None => (Mode::Filter(*filter), None, after),
        },
        Kind::Answer(..) => (Mode::All, None, after),
        Kind::Text => {
            let query = tokens[at].range.clone();
            let before = at.checked_sub(1).map(|before| &tokens[before].kind);
            let mode = match before {
                Some(Kind::Filter(filter)) => Mode::Filter(*filter),
                _ => Mode::All,
            };
            (mode, Some(query.clone()), query)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::ui) enum What {
    User(Id),
    Channel(Id),
    Word,
}

/// One suggestion: the answer it writes, and what it is.
#[derive(Clone, PartialEq, Debug)]
pub(in crate::ui) struct Found {
    pub text: String,
    pub what: What,
}

/// The suggestions for one filter.
#[derive(Clone, PartialEq, Debug)]
pub(in crate::ui) struct Group {
    pub filter: Filter,
    pub found: Vec<Found>,
}

/// `WL` of module 224467: the text is the start of "me", in the language of the interface or as `@me`.
fn means_me(query: &str) -> bool {
    let query = query.to_lowercase();
    let query = query.strip_prefix('@').unwrap_or(&query);
    dc_intl::t("Qf3ptv").starts_with(query) || "me".starts_with(query)
}

/// A word of a channel query (`T` in `queryChannels`, module 53799).
#[derive(Clone)]
struct Word {
    lower: String,
    /// The whole query, where it has several words. Its first space stands for a dash too.
    full: bool,
}

impl Word {
    fn of(query: &str) -> Vec<Word> {
        let lower = query.to_lowercase();
        let full = lower.contains(' ').then(|| Word {
            lower: lower.clone(),
            full: true,
        });
        let words = lower.split(' ').map(|word| Word {
            lower: word.to_owned(),
            full: false,
        });
        full.into_iter().chain(words).collect()
    }

    /// `eg`: how well a name in lower case matches.
    fn score(&self, name: &str, loose: bool) -> f64 {
        let dashed = self.full.then(|| self.lower.replacen(' ', "-", 1));
        let forms = [Some(self.lower.as_str()), dashed.as_deref()];
        let any = |found: &dyn Fn(&str) -> bool| forms.iter().flatten().any(|form| found(form));
        if any(&|form| name.starts_with(form)) {
            return if name == self.lower { 10. } else { 7. };
        }
        if any(&|form| name.contains(form)) {
            return 5.;
        }
        if self.lower.split([',', ' ']).all(|part| name.contains(part)) {
            return 3.;
        }
        if loose && fuzzy(&self.lower, name) { 1. } else { 0. }
    }
}

/// `eC`: the score of the word that matches best, which is then done with; the whole query takes every word along.
fn best_word(name: &str, words: &mut Vec<Word>, loose: bool) -> f64 {
    let (mut best, mut at) = (0., None);
    for (index, word) in words.iter().enumerate() {
        let score = word.score(name, loose);
        if score > best {
            (best, at) = (score, Some(index));
        }
    }
    match at {
        Some(at) if words[at].full => words.clear(),
        Some(at) => {
            words.remove(at);
        }
        None => {}
    }
    best
}

/// How a channel matches before its use counts. Words its own name lacks may be in `around`, the names of the server
/// and of its category, for half the score.
fn channel_score(name: &str, around: [&str; 2], words: &[Word], by_id: bool) -> f64 {
    let mut words = words.to_vec();
    let name = name.to_lowercase();
    let mut score = if by_id { 10. } else { best_word(&name, &mut words, true) };
    if score == 0. {
        return 0.;
    }
    if !words.is_empty() {
        for other in around.into_iter().filter(|other| !other.is_empty()) {
            score += 0.5 * best_word(&other.to_lowercase(), &mut words, false);
        }
        score = f64::min(6., score);
    }
    let left = match words.as_slice() {
        [] => false,
        [one] => !one.full && !by_id,
        _ => true,
    };
    if left { 0. } else { score }
}

/// Whether every word of `query` starts a name of another of `people` (`queryGroupDMs`). The last letter of a longer
/// word may still be on its way.
fn names_everyone(query: &str, people: &[Vec<String>]) -> bool {
    let words: Vec<&str> = query.split([' ', ',']).filter(|word| !word.is_empty()).collect();
    if words.len() < 2 || words.len() > people.len() {
        return false;
    }
    let names = |word: &str, person: &[String]| {
        let length = word.chars().count();
        let short = word.char_indices().last().map_or("", |(at, _)| &word[..at]);
        let start = if length >= 6 { short } else { word };
        person.iter().flat_map(|name| name.split_whitespace()).any(|name| {
            if length < 3 {
                name == word
            } else {
                name.len() >= word.len() && name.starts_with(start)
            }
        })
    };
    fn place(words: &[&str], taken: &mut Vec<usize>, fits: &dyn Fn(&str, usize) -> bool, people: usize) -> bool {
        let Some((word, rest)) = words.split_first() else {
            return true;
        };
        (0..people).any(|person| {
            if taken.contains(&person) || !fits(word, person) {
                return false;
            }
            taken.push(person);
            let placed = place(rest, taken, fits, people);
            taken.pop();
            placed
        })
    }
    place(&words, &mut Vec::new(), &|word, person| names(word, &people[person]), people.len())
}

fn is_vocal(kind: ChannelKind) -> bool {
    matches!(kind, ChannelKind::Voice | ChannelKind::Other(13))
}

impl Root {
    /// The place the box over the open channel searches.
    pub(in crate::ui) fn search_place(&self) -> Option<Place> {
        if let Some(guild) = self.guild {
            return Some(Place::Guild(guild));
        }
        let dm = self.current_dm()?;
        Some(if self.search_all_dms() { Place::Dms } else { Place::Dm(dm.id) })
    }

    /// Someone the stores or the open server know.
    pub(in crate::ui) fn search_person(&self, id: Id) -> Option<&User> {
        let me = || self.stores.current_user.as_ref().filter(|me| me.id == id);
        self.stores.users.get(&id).or_else(me).or_else(|| {
            let member = self.stores.members.get(self.guild?, id)?;
            Some(&member.user)
        })
    }

    fn hidden_from_search(&self, id: Id) -> bool {
        self.is_blocked(id) || self.stores.is_ignored(id)
    }

    /// `u_` of module 5990: Streamer Mode takes the filters that name people away, and one conversation has no `in:`.
    pub(in crate::ui) fn search_offers(&self, filter: Filter) -> bool {
        match filter {
            Filter::From | Filter::Mentions => !self.streamer_hides_personal(),
            Filter::In => match self.search_place() {
                Some(Place::Guild(_)) => true,
                Some(Place::Dms) => !self.streamer_hides_personal(),
                _ => false,
            },
            _ => true,
        }
    }

    /// The suggestions for the text at the caret (`D` of module 692986).
    pub(in crate::ui) fn search_suggestions(
        &self,
        mode: Mode,
        query: &str,
        tokens: &[Token],
    ) -> Vec<Group> {
        let query = query.trim();
        let (filters, limit): (&[Filter], usize) = match &mode {
            Mode::Filter(filter) => (std::slice::from_ref(filter), 10),
            Mode::All if !query.is_empty() => (&[Filter::From, Filter::In, Filter::Mentions], 3),
            _ => return Vec::new(),
        };
        let mut people = None;
        let mut groups = Vec::new();
        for filter in filters.iter().copied().filter(|filter| self.search_offers(*filter)) {
            let found = match filter {
                Filter::From | Filter::Mentions => people
                    .get_or_insert_with(|| self.search_people(query, limit, tokens))
                    .clone(),
                Filter::In => self.search_channels(query, limit),
                Filter::Has => words(query, tokens::HAS.iter().map(tokens::written)),
                Filter::AuthorType => words(query, tokens::AUTHOR_TYPES.iter().map(tokens::written)),
                Filter::Pinned => words("", ["true", "false"].into_iter()),
                _ => Vec::new(),
            };
            if !found.is_empty() {
                groups.push(Group { filter, found });
            }
        }
        groups
    }

    /// `et` of module 224467, and in a server the worker's list (module 787578).
    fn search_people(&self, query: &str, limit: usize, tokens: &[Token]) -> Vec<Found> {
        let ids = match self.search_place() {
            Some(Place::Guild(guild)) if query.is_empty() => self.recent_writers(guild, limit),
            Some(Place::Guild(guild)) => {
                let used = self.channel_use();
                let mut best = Best::default();
                for person in writers(&self.stores, query, guild, &self.loaded_writers(guild)) {
                    let boost = used.person(person.dm, person.friend);
                    best.push(person.score * boost, person.name, person.id);
                }
                let listed = |id: &Id| {
                    !self.hidden_from_search(*id)
                        && self.search_person(*id).is_some_and(|user| !user.non_user_bot())
                };
                best.first(limit, listed).into_iter().map(|found| found.item).collect()
            }
            Some(place) => self.dm_people(place, query, limit, tokens),
            None => Vec::new(),
        };
        let me = self.stores.current_user.as_ref().filter(|_| !query.is_empty() && means_me(query));
        let mine = me.map(|me| Found {
            text: "@me".to_owned(),
            what: What::User(me.id),
        });
        let others = ids
            .into_iter()
            .filter(|id| me.is_none_or(|me| me.id != *id))
            .filter_map(|id| {
                Some(Found {
                    text: self.search_person(id)?.user_tag(),
                    what: What::User(id),
                })
            });
        mine.into_iter().chain(others).collect()
    }

    fn dm_people(&self, place: Place, query: &str, limit: usize, tokens: &[Token]) -> Vec<Id> {
        let query = query.split('#').next().unwrap_or_default();
        let mut among: Vec<Id> = Vec::new();
        let conversations: Vec<Id> = match place {
            Place::Dm(dm) => vec![dm],
            _ => tokens
                .iter()
                .filter_map(|token| match &token.kind {
                    Kind::Answer(_, Answer::Channels(channels)) => Some(channels),
                    _ => None,
                })
                .flatten()
                .copied()
                .collect(),
        };
        for dm in self.stores.private_channels.iter().filter(|dm| conversations.contains(&dm.id)) {
            among.extend(dm.recipients.iter().filter(|id| !among.contains(id)).collect::<Vec<_>>());
        }
        let me = self.stores.current_user.as_ref();
        let people: Vec<&User> = if among.is_empty() {
            let mine = me.filter(|me| !self.stores.users.contains_key(&me.id));
            self.stores.users.values().chain(mine).collect()
        } else {
            among.retain(|id| me.is_none_or(|me| me.id != *id));
            among.iter().filter_map(|id| self.stores.users.get(id)).chain(me).collect()
        };
        let boost = self.people_boost();
        let people = people
            .into_iter()
            .filter(|user| !self.hidden_from_search(user.id))
            .map(|user| (user, self.stores.friend_nickname(user.id)));
        listed_people(query, people, boost, limit).into_iter().map(|found| found.item).collect()
    }

    fn channel_use(&self) -> ChannelUse {
        let (scores, frequent) = self.switcher_frecency();
        ChannelUse::new(&scores, &frequent)
    }

    fn people_boost(&self) -> impl Fn(Id) -> f64 + use<> {
        let used = self.channel_use();
        let dms: HashMap<Id, Id> = self
            .stores
            .private_channels
            .iter()
            .filter(|dm| dm.kind == 1)
            .filter_map(|dm| Some((*dm.recipients.first()?, dm.id)))
            .collect();
        let friends: HashSet<Id> = self
            .stores
            .relationships
            .iter()
            .filter(|(_, kind)| **kind == 1)
            .map(|(id, _)| *id)
            .collect();
        move |id| used.person(dms.get(&id).copied(), friends.contains(&id))
    }

    /// The authors of a server's loaded messages, and of what was found there before.
    fn loaded_writers(&self, guild: Id) -> Vec<Id> {
        let mut writers: HashSet<Id> = self.recent_result_authors(guild).iter().copied().collect();
        if let Some(guild) = self.stores.guild(guild) {
            let channels = guild.channels.iter().map(|channel| channel.id);
            let threads = guild.threads.iter().map(|thread| thread.id);
            for messages in channels.chain(threads).filter_map(|id| self.stores.messages.get(&id)) {
                writers.extend(messages.iter().map(|message| message.author.id));
            }
        }
        writers.into_iter().collect()
    }

    /// Who an empty `from:` names: those who wrote last in the open channel (`getRecentlyTalked`), then the authors of
    /// earlier results (module 268988).
    fn recent_writers(&self, guild: Id, limit: usize) -> Vec<Id> {
        let here = self.guild.and(self.channel).and_then(|id| self.stores.messages.get(&id));
        let mut talked: Vec<Id> = Vec::new();
        for message in here.into_iter().flatten().rev() {
            let id = message.author.id;
            let joined = |member: &dc_state::members::Member| member.joined_at.is_some() && !member.pending;
            if talked.len() < limit
                && !talked.contains(&id)
                && self.search_person(id).is_some_and(|user| !user.non_user_bot())
                && self.stores.members.get(guild, id).is_some_and(joined)
            {
                talked.push(id);
            }
        }
        for id in self.recent_result_authors(guild) {
            if !talked.contains(id) && self.search_person(*id).is_some_and(|user| !user.non_user_bot()) {
                talked.push(*id);
            }
        }
        talked.retain(|id| !self.hidden_from_search(*id));
        talked.truncate(limit);
        talked
    }

    /// `en` of module 224467.
    fn search_channels(&self, query: &str, limit: usize) -> Vec<Found> {
        let query = tokens::typed_name(query);
        match self.current_guild() {
            Some(guild) => self.guild_channels_found(guild, &query, limit),
            None => self.dms_found(&query, limit),
        }
    }

    /// `queryChannels` twice: what can be written in and its threads, then voice and stage channels.
    fn guild_channels_found(&self, guild: &Guild, query: &str, limit: usize) -> Vec<Found> {
        let words = Word::of(query);
        let used = self.channel_use();
        let by_id = |id: Id| query.parse() == Ok(id);
        let category = |parent: Option<Id>| {
            let parent = parent.and_then(|id| guild.channels.iter().find(|known| known.id == id));
            parent.map_or("", |parent| parent.name.as_str())
        };
        // `ef` and the use of the channel itself, which lifts a good match to ten and any other to seven.
        let total = |score: f64, id: Id| {
            let most = if score >= 7. { 10. } else { 7. };
            f64::min(score + 3. * f64::min(used.score(id), 1.), most) * used.channel(id)
        };
        let thread_score = |thread: &Thread, score: f64| {
            score - if thread.archived { 3. } else { 0. } - if thread.joined { 0. } else { 5. }
        };
        let (mut written, mut vocal) = (Best::default(), Best::default());
        for channel in guild.channels.iter().filter(|channel| channel.kind != ChannelKind::Category) {
            let around = [guild.name.as_str(), category(channel.parent_id)];
            let score = channel_score(&channel.name, around, &words, by_id(channel.id));
            if score > 0. {
                let list = if is_vocal(channel.kind) { &mut vocal } else { &mut written };
                list.push(total(score, channel.id), channel.name.as_str(), channel.id);
            }
        }
        for thread in &guild.threads {
            let around = [guild.name.as_str(), category(Some(thread.parent_id))];
            let score = channel_score(&thread.name, around, &words, by_id(thread.id));
            if score > 0. {
                let score = total(thread_score(thread, score), thread.id);
                written.push(score, thread.name.as_str(), thread.id);
            }
        }
        // Working out a permission costs more than a comparison: only for those that can be listed.
        let seen = |id: &Id| {
            if let Some(thread) = guild.threads.iter().find(|thread| thread.id == *id) {
                return can_view_guild_thread(&self.stores, guild, thread);
            }
            guild.channels.iter().find(|channel| channel.id == *id).is_some_and(|channel| {
                let entered = !is_vocal(channel.kind)
                    || guild.role_permissions.is_empty()
                    || self.stores.me().is_none_or(|me| {
                        permissions::can_in_channel(guild, channel, me, permissions::CONNECT)
                    });
                entered && can_view_guild_channel(&self.stores, guild, channel)
            })
        };
        let mut ids: Vec<Id> = written.first(limit, seen).into_iter().map(|found| found.item).collect();
        ids.extend(vocal.first(limit - ids.len(), seen).into_iter().map(|found| found.item));
        if query.is_empty()
            && let Some(open) = self.channel.filter(seen)
        {
            ids.retain(|id| *id != open);
            ids.insert(0, open);
            ids.truncate(limit);
        }
        let names: HashMap<Id, String> = super::prefill::guild_channel_names(guild).into_iter().collect();
        ids.into_iter()
            .filter_map(|id| {
                let thread = || guild.threads.iter().find(|thread| thread.id == id);
                let text = names.get(&id).cloned().or_else(|| Some(thread()?.name.clone()))?;
                Some(Found {
                    text,
                    what: What::Channel(id),
                })
            })
            .collect()
    }

    /// The conversations a search of all direct messages can be narrowed to: groups by their name or their members'
    /// (`queryGroupDMs`), direct messages by the other person's (`queryDMChannels`).
    fn dms_found(&self, query: &str, limit: usize) -> Vec<Found> {
        let used = self.channel_use();
        let boost = self.people_boost();
        let plain = |text: &str| fold(&skeleton(&text.to_lowercase()));
        let typed = plain(query);
        let score = |name: &str| {
            let word = Word {
                lower: typed.clone(),
                full: false,
            };
            word.score(name, true)
        };
        let mut best = Best::default();
        for dm in self.stores.pickable_private_channels().filter(|dm| dm.kind == 3) {
            let name = self.private_channel_name(dm);
            let people: Vec<Vec<String>> = dm
                .recipients
                .iter()
                .filter_map(|id| self.stores.users.get(id))
                .map(|user| {
                    let nickname = self.stores.friend_nickname(user.id);
                    let names = [Some(user.username.as_str()), user.global_name.as_deref(), nickname];
                    names.into_iter().flatten().map(plain).collect()
                })
                .collect();
            let members = people.iter().flatten().map(|name| f64::min(5., score(name)));
            let mut found = members.fold(score(&plain(&name)), f64::max);
            if names_everyone(&typed, &people) {
                found = found.max(8.);
            }
            if found > 0. {
                best.push(found * used.channel(dm.id), name.clone(), (dm.id, name));
            }
        }
        let others: HashMap<Id, Id> = self
            .stores
            .pickable_private_channels()
            .filter(|dm| dm.kind == 1)
            .filter_map(|dm| Some((self.stores.dm_recipient(dm)?.id, dm.id)))
            .collect();
        let people = others
            .keys()
            .filter_map(|id| self.stores.users.get(id))
            .map(|user| (user, self.stores.friend_nickname(user.id)));
        for person in listed_people(query, people, boost, limit) {
            if let (Some(dm), Some(user)) = (others.get(&person.item), self.stores.users.get(&person.item)) {
                best.push(person.score, person.name, (*dm, user.user_tag()));
            }
        }
        let mut found: Vec<Found> = best
            .first(limit, |_| true)
            .into_iter()
            .map(|found| Found {
                text: found.item.1,
                what: What::Channel(found.item.0),
            })
            .collect();
        if query.is_empty()
            && let Some(open) = self.current_dm()
            && let Some(text) = self.dm_search_name(open)
        {
            let open = Found {
                text,
                what: What::Channel(open.id),
            };
            found.retain(|other| other.what != open.what);
            found.insert(0, open);
            found.truncate(limit);
        }
        found
    }

    /// What `in:` calls a conversation: a group by its name, a direct message by the other person's tag.
    pub(super) fn dm_search_name(&self, dm: &dc_state::PrivateChannel) -> Option<String> {
        if dm.kind == 1 {
            return self.stores.dm_recipient(dm).map(User::user_tag);
        }
        Some(self.private_channel_name(dm))
    }
}

/// `ee` of module 224467: the words that have the typed letters in order.
fn words<'a>(query: &str, all: impl Iterator<Item = &'a str>) -> Vec<Found> {
    let query = query.to_lowercase();
    all.filter(|word| fuzzy(&query, &word.to_lowercase()))
        .map(|word| Found {
            text: word.to_owned(),
            what: What::Word,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::tokens::{Names, scan};
    use super::*;

    struct Known;
    impl Names for Known {
        fn user(&self, value: &str) -> Option<Id> {
            (value == "lorean").then_some(1)
        }
        fn channels(&self, _: &str) -> Vec<Id> {
            Vec::new()
        }
    }

    /// The mode with the caret at the `|` of `text`, the query, and the text a suggestion takes the place of.
    fn mode(text: &str) -> (Mode, Option<String>, String) {
        let caret = text.find('|').unwrap();
        let text = text.replace('|', "");
        let (mode, query, at) = mode_at(&scan(&text, &Known), Some(caret));
        (mode, query.map(|query| text[query].to_owned()), format!("{}<{}>", &text[..at.start], &text[at]))
    }

    #[test]
    fn the_caret_says_what_is_suggested() {
        let some = |text: &str| Some(text.to_owned());
        let from = Mode::Filter(Filter::From);
        assert_eq!(mode("|"), (Mode::Empty, None, "<>".into()));
        assert_eq!(mode("he|llo"), (Mode::All, some("hello"), "<hello>".into()));
        assert_eq!(mode("from:|"), (from, None, "from:<>".into()));
        assert_eq!(mode("from: jo hn|"), (from, some(" jo hn"), "from:< jo hn>".into()));
        assert_eq!(mode("fr|om: jo"), (from, some(" jo"), "from:< jo>".into()));
        assert_eq!(mode("from:| has:"), (from, some(" "), "from:< >".into()));
        // A name that is complete is not asked about any more.
        assert_eq!(mode("from: lorean|"), (Mode::All, None, "from: lorean<>".into()));
        assert_eq!(mode("from: lorean he|y"), (Mode::All, some(" hey"), "from: lorean< hey>".into()));
        assert_eq!(mode("in: general from:|"), (from, None, "in: general from:<>".into()));
        let (mode, _, at) = mode_at(&scan("hello", &Known), None);
        assert_eq!((mode, at), (Mode::All, 0..0));
    }

    #[test]
    fn me_is_the_account_itself() {
        for query in ["m", "ME", "@", "@me", "@M"] {
            assert!(means_me(query), "{query}");
        }
        assert!(!means_me("mel"));
        assert!(!means_me("e"));
    }

    #[test]
    fn a_channel_is_found_by_its_name_and_its_category() {
        let score = |query: &str, name: &str| channel_score(name, ["My Server", "Text Channels"], &Word::of(query), false);
        assert_eq!(score("general", "general"), 10.);
        assert_eq!(score("gen", "general"), 7.);
        assert_eq!(score("general chat", "general-chat"), 7.);
        assert_eq!(score("chat", "general-chat"), 5.);
        assert_eq!(score("gnrl", "general"), 1.);
        assert_eq!(score("", "general"), 7.);
        // The words the name lacks are looked for in the category's.
        assert_eq!(score("text general", "general"), 6.);
        assert_eq!(score("music general", "general"), 0.);
        assert_eq!(score("xyz", "general"), 0.);
    }

    #[test]
    fn a_group_is_found_by_the_names_of_its_members() {
        let people = vec![vec!["alice smith".to_owned()], vec!["bob".to_owned()], vec!["aliciana".to_owned()]];
        assert!(names_everyone("bob ali", &people));
        assert!(names_everyone("ali, alician", &people));
        assert!(!names_everyone("bob bob", &people));
        assert!(!names_everyone("ali", &people));
        assert!(!names_everyone("bo ali", &people));
    }

    #[test]
    fn words_are_found_by_their_letters_in_order() {
        let found = |query: &str| -> Vec<String> {
            words(query, tokens::HAS.iter().map(tokens::written)).into_iter().map(|found| found.text).collect()
        };
        assert_eq!(found("").len(), 9);
        assert_eq!(found("Im"), ["image"]);
        assert_eq!(found("fw"), ["forward"]);
    }
}
