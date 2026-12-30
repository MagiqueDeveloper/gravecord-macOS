//! Comparing names with what is typed: the scorers of the quick switcher (modules 787578 and 997625) and what they
//! share with the composer's lists (`autocomplete`).
//!
//! A key press compares the query with every name the account knows, and few of them match. The query is worked out
//! once ([`Typed`]); a name in ASCII, which most are, is then read in place, and [`InOrder`] turns down the names that
//! cannot match in one pass over their bytes.

#[cfg(test)]
mod plain;
#[cfg(test)]
mod tests;

use crate::autocomplete::{fuzzy, skeleton, strip_marks};
use crate::confusables::SKELETON;
use crate::{Id, Stores, User};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// `S8` of one lower-case ASCII character, where that is not the character itself.
fn plain_skeleton(byte: u8) -> Option<&'static str> {
    Some(match byte {
        b'"' => "''",
        b'%' => "\u{ba}/\u{2080}",
        b'0' => "o",
        b'1' | b'|' => "l",
        b'`' => "'",
        b'm' => "rn",
        _ => return None,
    })
}

/// Whether the characters of a wanted text appear in a name in order (module 91871), read off the name's bytes.
///
/// `steps` has two bits for each place in the wanted text: how many places further a byte brings a search that
/// stands there. A byte that stands for several characters (a skeleton) can bring it further than one.
pub(crate) struct InOrder {
    steps: [u64; 256],
    end: u32,
}

/// The places that fit in a word of `InOrder::steps`, with one left for the end.
const MOST_PLACES: usize = 31;

impl InOrder {
    /// For ASCII names in any case and lower-case names in UTF-8. `None` when `wanted` is too long for it.
    pub(crate) fn new(wanted: &str) -> Option<Self> {
        let mut made = Self::exact(wanted)?;
        made.fold_case();
        Some(made)
    }

    /// For names in any script, taken as they are written.
    pub(crate) fn exact(wanted: &str) -> Option<Self> {
        let mut steps = [0; 256];
        let mut end = 0;
        for wanted in wanted.chars() {
            if end as usize == 2 * MOST_PLACES {
                return None;
            }
            // Another character is one no name in ASCII has.
            if wanted.is_ascii() {
                steps[wanted as usize] |= 1 << end;
            }
            end += 2;
        }
        Some(Self { steps, end })
    }

    /// For the skeletons of ASCII names in any case. `wanted` is a skeleton already.
    pub(crate) fn skeleton(wanted: &str) -> Option<Self> {
        let mut made = Self::exact(wanted)?;
        let wanted: Vec<char> = wanted.chars().collect();
        for byte in 0..128 {
            let Some(stands_for) = plain_skeleton(byte) else {
                continue;
            };
            let mut steps = 0;
            for from in 0..wanted.len() {
                let mut at = from;
                for found in stands_for.chars() {
                    at += usize::from(wanted.get(at) == Some(&found));
                }
                steps |= ((at - from) as u64) << (2 * from);
            }
            made.steps[usize::from(byte)] = steps;
        }
        made.fold_case();
        Some(made)
    }

    fn fold_case(&mut self) {
        self.steps.copy_within(97..123, 65);
    }

    #[inline]
    pub(crate) fn within(&self, name: &[u8]) -> bool {
        let mut at = 0;
        for byte in name {
            at += ((self.steps[usize::from(*byte)] >> at) & 3) as u32 * 2;
        }
        at == self.end
    }
}

/// Finds a lower-case text in ASCII names in any case and lower-case names in UTF-8, looking past the bytes in
/// `skipped`: bit `n` of the search's state says that the last `n + 1` bytes read are the first ones wanted.
pub(crate) struct Within {
    places: [u64; 256],
    last: u64,
    length: usize,
    skipped: [u8; 3],
}

impl Within {
    /// `None` when `wanted` is empty or too long for it.
    pub(crate) fn new(wanted: &str, skipped: [u8; 3]) -> Option<Self> {
        if wanted.is_empty() || wanted.len() > 64 {
            return None;
        }
        let mut places = [0; 256];
        for (place, byte) in wanted.bytes().enumerate() {
            places[usize::from(byte)] |= 1 << place;
        }
        places.copy_within(97..123, 65);
        Some(Self {
            places,
            last: 1 << (wanted.len() - 1),
            length: wanted.len(),
            skipped,
        })
    }

    /// Whether the name has the text, and whether it starts with it.
    #[inline]
    pub(crate) fn find(&self, name: &[u8]) -> Option<bool> {
        let (mut state, mut read) = (0u64, 0);
        for byte in name {
            if self.skipped.contains(byte) {
                continue;
            }
            read += 1;
            state = ((state << 1) | 1) & self.places[usize::from(*byte)];
            if state & self.last != 0 {
                return Some(read == self.length);
            }
        }
        None
    }
}

/// Whether `name`, ASCII in any case or in lower case, starts with the lower-case `wanted`.
#[inline]
pub(crate) fn starts(name: &[u8], wanted: &[u8]) -> bool {
    name.len() >= wanted.len() && name[..wanted.len()].eq_ignore_ascii_case(wanted)
}

/// Whether `name`, ASCII in any case or in lower case, contains the lower-case `wanted`.
#[inline]
pub(crate) fn contains(name: &[u8], wanted: &[u8]) -> bool {
    let Some((first, rest)) = wanted.split_first() else {
        return true;
    };
    let Some(last) = name.len().checked_sub(wanted.len()) else {
        return false;
    };
    (0..=last).any(|at| {
        name[at].to_ascii_lowercase() == *first
            && name[at + 1..=at + rest.len()].eq_ignore_ascii_case(rest)
    })
}

/// NFD / accent stripping + lowercase (`787578` / `240248:sS`).
pub fn fold(text: &str) -> String {
    // A plain name, which most are, has no marks to take off.
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    strip_marks(text).to_lowercase()
}

fn is_separator(c: char) -> bool {
    matches!(c, ' ' | '-' | '_')
}

/// Space, hyphen, and underscore stripping (`eb` in `997625`).
fn strip_separators(text: &str) -> String {
    text.chars().filter(|c| !is_separator(*c)).collect()
}

/// A query as names are compared with it.
pub struct Typed {
    folded: String,
    stripped: String,
    skeleton: String,
    /// `stripped` in a name in order, or `folded` when it is nothing but separators. A name without it matches in no
    /// way but by its skeleton: having the query at its start, inside it or in order all bring this along, with the
    /// separators and without them.
    order: Option<InOrder>,
    /// `skeleton` in the skeleton of an ASCII name in order.
    skeleton_order: Option<InOrder>,
    /// `stripped` in one piece in a name without its separators.
    piece: Option<Within>,
    /// Whether an ASCII name that has `stripped` in order also has `skeleton` in its skeleton in order.
    skeleton_first: bool,
}

impl Typed {
    pub fn new(query: &str) -> Self {
        let folded = fold(query);
        let stripped = strip_separators(&folded);
        let skeleton = skeleton(&folded);
        let wanted = if stripped.is_empty() {
            &folded
        } else {
            &stripped
        };
        Self {
            order: InOrder::new(wanted),
            skeleton_order: InOrder::skeleton(&skeleton),
            piece: Within::new(&stripped, *b" -_"),
            skeleton_first: folded.is_ascii() && folded == stripped,
            folded,
            stripped,
            skeleton,
        }
    }

    /// The query without marks, in lower case.
    pub fn folded(&self) -> &str {
        &self.folded
    }

    fn wanted(&self) -> &str {
        if self.stripped.is_empty() {
            &self.folded
        } else {
            &self.stripped
        }
    }

    /// `order` on a name that is ASCII or folded.
    #[inline]
    fn in_order(&self, name: &str) -> bool {
        match &self.order {
            // `order` knows ASCII characters only: with any other wanted it finds nothing, which is right for a name
            // in ASCII and may be wrong for one that is not.
            Some(order) if name.is_ascii() || self.wanted().is_ascii() => {
                order.within(name.as_bytes())
            }
            _ => fuzzy(self.wanted(), &name.to_ascii_lowercase()),
        }
    }

    /// Whether the skeleton of a name that is ASCII or folded has the query's in order.
    #[inline]
    fn skeleton_in_order(&self, name: &str) -> bool {
        match &self.skeleton_order {
            Some(order) if name.is_ascii() => order.within(name.as_bytes()),
            _ => fuzzy(&self.skeleton, &skeleton(&name.to_ascii_lowercase())),
        }
    }

    /// Whether a name that is ASCII or folded has the query, separators aside, and whether it starts with it.
    fn piece_in(&self, name: &str) -> Option<bool> {
        if let Some(piece) = &self.piece {
            return piece.find(name.as_bytes());
        }
        let name = name.to_ascii_lowercase();
        let (name, wanted) = if self.stripped.is_empty() {
            (name, &self.folded)
        } else {
            (strip_separators(&name), &self.stripped)
        };
        name.find(wanted.as_str()).map(|at| at == 0)
    }

    /// Scores a name of a person (`787578`): `10` prefix, `5` substring, `1` fuzzy / skeleton fuzzy.
    #[inline]
    pub fn person(&self, name: &str) -> f64 {
        if name.is_empty() || self.folded.is_empty() {
            return 0.;
        }
        if name.is_ascii() {
            return self.folded_person(name);
        }
        let name = fold(name);
        if name.is_empty() {
            return 0.;
        }
        self.folded_person(&name)
    }

    #[inline]
    fn folded_person(&self, name: &str) -> f64 {
        if self.skeleton_first && name.is_ascii() {
            if !self.skeleton_in_order(name) {
                return 0.;
            }
            if !self.in_order(name) {
                return 1.;
            }
        } else if !self.in_order(name) {
            let alike = !self.skeleton.is_empty() && self.skeleton_in_order(name);
            return f64::from(u8::from(alike));
        }
        match self.piece_in(name) {
            Some(true) => 10.,
            Some(false) => 5.,
            None => 1.,
        }
    }

    /// Official string scorer `eT` (`997625`):
    /// `10` exact, `9` prefix, `8` stripped prefix, `7` substring, `6` stripped substring,
    /// `5 * len_ratio` fuzzy, `4 * len_ratio` stripped fuzzy.
    #[inline]
    pub fn name(&self, name: &str) -> f64 {
        if name.is_empty() || self.folded.is_empty() {
            return 0.;
        }
        if name.is_ascii() {
            return if self.in_order(name) {
                self.matched_name(name)
            } else {
                0.
            };
        }
        let name = fold(name);
        if name.is_empty() || !self.in_order(&name) {
            return 0.;
        }
        self.matched_name(&name)
    }

    /// `name` for one that has `wanted` in order.
    fn matched_name(&self, name: &str) -> f64 {
        let (query, bytes) = (self.folded.as_bytes(), name.as_bytes());
        if starts(bytes, query) {
            return if bytes.len() == query.len() { 10. } else { 9. };
        }
        let piece = self.piece_in(name);
        if !self.stripped.is_empty() && piece == Some(true) {
            return 8.;
        }
        if piece.is_some() {
            // The query as typed can only be where it is without the separators.
            if contains(bytes, query) {
                return 7.;
            }
            if !self.stripped.is_empty() {
                return 6.;
            }
        }
        let length = |text: &str| text.chars().count() as f64;
        if self.folded == self.wanted() || fuzzy(&self.folded, &name.to_ascii_lowercase()) {
            return 5. * (length(&self.folded) / length(name));
        }
        let own = name.chars().filter(|c| !is_separator(*c)).count() as f64;
        4. * (length(&self.stripped) / own)
    }
}

/// The hasher of maps that live for one search: ids are handed out by the server, not chosen by who sends them.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(u64::from(*byte));
        }
    }

    fn write_u64(&mut self, id: u64) {
        let mixed = (self.0 ^ id).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = mixed ^ (mixed >> 32);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type IdMap<T> = HashMap<Id, T, BuildHasherDefault<IdHasher>>;
type IdSet = HashSet<Id, BuildHasherDefault<IdHasher>>;

const FRIEND: u64 = 1;
const BLOCKED: u64 = 2;

/// Someone the quick switcher can go to.
#[derive(Clone, Debug, PartialEq)]
pub struct Person<'a> {
    pub id: Id,
    /// The name that matched best, or the username when nothing was asked for.
    pub name: Cow<'a, str>,
    pub score: f64,
    pub friend: bool,
    /// The direct message with them.
    pub dm: Option<Id>,
}

/// A name that matched: whose it is, its place among the names of that person, and its score.
struct Hit<'a> {
    id: Id,
    place: u32,
    score: f64,
    name: &'a str,
}

/// Which of the people the account knows are looked through.
#[derive(Clone, Copy)]
enum Among<'a> {
    /// Everyone but the account itself.
    Known,
    /// Friends and the members of a server, without the account itself. Only that server's nicknames count.
    FriendsAndMembers(Id),
    /// The members of a server and those who wrote there, the account itself too. Nicknames of every server count.
    Writers(Id, &'a [Id]),
}

/// Everyone the account knows whose names match `query`, by id (`450827` / `787578`): the people of `stores.users`
/// and `stores.members` without the account itself, those it blocked and those it ignores. With `only` they are
/// friends or members of that server, and of the server nicknames only the ones there count.
///
/// The names of one person are tried in the order username, friend nickname, global name, server nicknames; the
/// first of the best ones is given. Someone whose id is `query` matches by it.
pub fn people<'a>(stores: &'a Stores, query: Option<&str>, only: Option<Id>) -> Vec<Person<'a>> {
    matching(stores, query, only.map_or(Among::Known, Among::FriendsAndMembers))
}

/// The people a message search of `guild` can name whose names match `query`, by id: its members and `wrote`, the
/// authors of the messages there that are loaded, whom the worker takes for members too (`787578`). The account itself
/// is one of them. An account that still has a discriminator is found by `name#1234`.
pub fn writers<'a>(stores: &'a Stores, query: &str, guild: Id, wrote: &[Id]) -> Vec<Person<'a>> {
    matching(stores, Some(query), Among::Writers(guild, wrote))
}

fn matching<'a>(stores: &'a Stores, query: Option<&str>, among: Among) -> Vec<Person<'a>> {
    let typed = query.map(Typed::new);
    let score = |name: &str| typed.as_ref().map_or(0., |typed| typed.person(name));
    let (only, guild) = match among {
        Among::Known => (None, None),
        Among::FriendsAndMembers(guild) => (Some(guild), Some(guild)),
        Among::Writers(guild, _) => (None, Some(guild)),
    };
    let tags = matches!(among, Among::Writers(..)) && query.is_some_and(|query| query.contains('#'));
    let mut hits: Vec<Hit<'a>> = Vec::new();
    let mut own_names = |user: &'a User| {
        let (mut place, mut name) = (0, user.username.as_str());
        let mut best = match user.legacy_discriminator() {
            Some(number) if tags => score(&format!("{name}#{number}")),
            _ => score(name),
        };
        if let Some(global) = user.global_name.as_deref()
            && best < 10.
            && typed.is_some()
        {
            let other = score(global);
            if other > best {
                (place, name, best) = (2, global, other);
            }
        }
        if best > 0. || typed.is_none() {
            hits.push(Hit {
                id: user.id,
                place,
                score: best,
                name,
            });
        }
    };
    let mut known =
        IdSet::with_capacity_and_hasher(stores.users.len(), BuildHasherDefault::default());
    for (id, user) in &stores.users {
        known.insert(*id);
        own_names(user);
    }
    if let Some(me) = &stores.current_user
        && matches!(among, Among::Writers(..))
        && known.insert(me.id)
    {
        own_names(me);
    }
    let mut nicknames = Vec::new();
    let mut here = IdSet::default();
    if let Among::Writers(_, wrote) = among {
        here.extend(wrote);
    }
    for (index, known_guild) in stores.guilds.iter().enumerate() {
        let is_only = only == Some(known_guild.id);
        for member in stores.members.of(known_guild.id) {
            let id = member.user.id;
            if known.insert(id) {
                own_names(&member.user);
            }
            if guild == Some(known_guild.id) {
                here.insert(id);
            }
            if (is_only || only.is_none())
                && let Some(nick) = member.nick.as_deref()
                && typed.is_some()
            {
                nicknames.push((id, index, nick));
            }
        }
    }
    let nicked = nicknames.into_iter().filter_map(|(id, index, name)| {
        let score = score(name);
        // A nickname they also have in a server before this one counts as that server's.
        let counts = score > 0.
            && (only.is_none()
                || !stores.guilds[..index].iter().any(|guild| {
                    let member = stores.members.find(guild.id, id);
                    member.is_some_and(|member| member.nick.as_deref() == Some(name))
                }));
        counts.then_some(Hit {
            id,
            place: index as u32 + 3,
            score,
            name,
        })
    });
    hits.extend(nicked);
    if typed.is_some() {
        for (id, name) in &stores.relationship_nicknames {
            let score = score(name);
            if score > 0. && known.contains(id) {
                hits.push(Hit {
                    id: *id,
                    place: 1,
                    score,
                    name,
                });
            }
        }
    }
    let by_id = query
        .and_then(|query| query.parse::<Id>().ok().filter(|id| id.to_string() == query))
        .filter(|id| known.contains(id));
    if let Some(id) = by_id {
        hits.push(Hit {
            id,
            place: 0,
            score: 0.,
            name: "",
        });
    }
    hits.sort_unstable_by_key(|hit| (hit.id, hit.place));

    let me = stores.current_user.as_ref().map(|me| me.id);
    let relationships: IdMap<u64> = stores
        .relationships
        .iter()
        .map(|(id, kind)| (*id, *kind))
        .collect();
    let mut dms = IdMap::default();
    for dm in &stores.private_channels {
        if dm.kind == 1 && dm.recipients.len() == 1 {
            dms.entry(dm.recipients[0]).or_insert(dm.id);
        }
    }
    let mut people = Vec::new();
    for names in hits.chunk_by(|a, b| a.id == b.id) {
        let id = names[0].id;
        let relationship = relationships.get(&id).copied();
        let friend = relationship == Some(FRIEND);
        let listed = match among {
            Among::Known => Some(id) != me,
            Among::FriendsAndMembers(_) => Some(id) != me && (friend || here.contains(&id)),
            Among::Writers(..) => here.contains(&id),
        };
        if !listed || relationship == Some(BLOCKED) || stores.ignored.contains(&id) {
            continue;
        }
        let mut best = &names[0];
        for name in &names[1..] {
            if name.score > best.score {
                best = name;
            }
        }
        let (name, score) = if by_id == Some(id) {
            (Cow::Owned(id.to_string()), 10.)
        } else {
            (Cow::Borrowed(best.name), best.score)
        };
        people.push(Person {
            id,
            name,
            score,
            friend,
            dm: dms.get(&id).copied(),
        });
    }
    people
}

/// The people of a list that `query` finds (`eN`, module 53799), by id, at most `limit`. A name that starts with the
/// query counts ten, one that only looks as if it did counts one, both times `boost`; the names that have the query's
/// letters in order fill what is left. An empty query finds everyone. Each person comes with their nickname, and the
/// found ones with the name they are sorted by.
pub fn listed_people<'a>(
    query: &str,
    people: impl Iterator<Item = (&'a User, Option<&'a str>)>,
    boost: impl Fn(Id) -> f64,
    limit: usize,
) -> Vec<Listed<'a, Id>> {
    /// How many names may match by their letters alone.
    const LOOSE: usize = 50;
    let query = query.to_lowercase();
    let alike = skeleton(&query);
    let (mut firm, mut loose) = (Best::default(), Best::default());
    for (user, nickname) in people {
        let global = user.global_name.as_deref();
        let name = global.or(nickname).unwrap_or(&user.username);
        let names = [Some(user.username.as_str()), nickname, global];
        let any = |found: &dyn Fn(&str) -> bool| names.iter().flatten().any(|name| found(name));
        if any(&|name| name.to_lowercase().starts_with(&query) || fold(name).starts_with(&query)) {
            firm.push(10. * boost(user.id), name, user.id);
        } else if any(&|name| skeleton(&fold(name)).starts_with(&alike)) {
            firm.push(boost(user.id), name, user.id);
        } else if loose.0.len() < LOOSE
            && any(&|name| {
                let name = fold(name);
                fuzzy(&query, &name) || fuzzy(&alike, &skeleton(&name))
            })
        {
            loose.push(boost(user.id), name, user.id);
        }
    }
    let mut found = firm.first(limit, |_| true);
    found.extend(loose.first(limit - found.len(), |_| true));
    found
}

/// The first bytes of a name that is ASCII or in lower case already, as a number in the order of the lower-case names.
fn first_bytes(name: &str) -> u64 {
    let mut first = [0; 8];
    let length = name.len().min(8);
    first[..length].copy_from_slice(&name.as_bytes()[..length]);
    first.make_ascii_lowercase();
    u64::from_be_bytes(first)
}

/// `first_bytes` of any name: most names are put in order by it, without reading them again.
pub(crate) fn first_bytes_lower(name: &str) -> u64 {
    if name.is_ascii() {
        first_bytes(name)
    } else {
        first_bytes(&name.to_lowercase())
    }
}

fn compare_with(a: &str, b: &str, lower: fn(&str) -> String) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        let lower = |byte: u8| byte.to_ascii_lowercase();
        return a.bytes().map(lower).cmp(b.bytes().map(lower));
    }
    lower(a).cmp(&lower(b))
}

/// The order of two names in lower case.
pub(crate) fn compare_lower(a: &str, b: &str) -> Ordering {
    compare_with(a, b, str::to_lowercase)
}

/// Something to list, by falling score and then by its folded name (`989133`).
pub struct Listed<'a, T> {
    pub score: f64,
    pub name: Cow<'a, str>,
    pub item: T,
    first: u64,
    place: u32,
}

/// The matches of one kind. They are put in order only as far as they are listed.
pub struct Best<'a, T>(Vec<Listed<'a, T>>);

impl<T> Default for Best<'_, T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'a, T> Best<'a, T> {
    pub fn push(&mut self, score: f64, name: impl Into<Cow<'a, str>>, item: T) {
        let name = name.into();
        self.0.push(Listed {
            score,
            first: if name.is_ascii() {
                first_bytes(&name)
            } else {
                first_bytes(&fold(&name))
            },
            place: self.0.len() as u32,
            name,
            item,
        });
    }

    /// The first `limit` of those that `keep` takes; of equal ones the one added first. `keep` is asked in that order
    /// and not about more than it has to be.
    pub fn first(self, limit: usize, mut keep: impl FnMut(&T) -> bool) -> Vec<Listed<'a, T>> {
        let order = |a: &Listed<'a, T>, b: &Listed<'a, T>| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.first.cmp(&b.first))
                .then_with(|| compare_with(&a.name, &b.name, fold))
                .then_with(|| a.place.cmp(&b.place))
        };
        let mut rest = self.0;
        let mut listed = Vec::new();
        let mut part = limit.max(32);
        while !rest.is_empty() && listed.len() < limit {
            // The best ones go to the end, where they can be taken off.
            let from = rest.len().saturating_sub(part);
            if from > 0 {
                rest.select_nth_unstable_by(from, |a, b| order(b, a));
            }
            let mut next = rest.split_off(from);
            next.sort_unstable_by(order);
            let room = limit - listed.len();
            listed.extend(next.into_iter().filter(|one| keep(&one.item)).take(room));
            part *= 2;
        }
        listed
    }
}

/// The skeleton of one character, if it has another (`S8`).
pub(crate) fn skeleton_of(c: char) -> Option<&'static str> {
    /// Where the characters of each block of 256 start in `SKELETON`.
    const BLOCKS: [u16; 0x302] = {
        let mut starts = [0; 0x302];
        let (mut block, mut at) = (0, 0);
        while block < starts.len() {
            while at < SKELETON.len() && (SKELETON[at].0 as usize) < block << 8 {
                at += 1;
            }
            starts[block] = at as u16;
            block += 1;
        }
        // The last one stands for everything behind.
        starts[0x301] = SKELETON.len() as u16;
        starts
    };
    let block = (c as usize >> 8).min(BLOCKS.len() - 2);
    let part = &SKELETON[usize::from(BLOCKS[block])..usize::from(BLOCKS[block + 1])];
    let at = part.binary_search_by(|(key, _)| key.cmp(&c)).ok()?;
    Some(part[at].1)
}
