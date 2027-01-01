//! IRememberYou (`src/equicordplugins/iRememberYou/index.tsx`, GPL-3.0-or-later): the people and servers it saved, in
//! `irememberyou.json` of the data folder.
//!
//! A thread of its own holds them, reads the file and writes it. The interface sends it what was seen and gets counts,
//! the rows of a search or the whole as text back, so nothing it does takes longer with a longer list. New people and
//! changed names are written about a second later, together with those that follow; that somebody was only seen again
//! is written at most once a day.
//!
//! The original never lets anyone go. Here the members of servers do past [`MEMBER_LIMIT`], those seen longest ago
//! first. DM partners, friends, server owners and the people who were answered or mentioned stay. Before the first of
//! them goes, the whole list is kept in [`WHOLE_FILE`] beside the file.

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;
use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

pub(crate) const FILE: &str = "irememberyou.json";
/// The list as it was before anyone was let go. Written once, gone with [`Store::clear`].
const WHOLE_FILE: &str = "irememberyou.all.json";
/// Where earlier versions kept everything: a key of `storage.json`.
pub(crate) const OLD_KEY: &str = "plugin-irememberyou-data";
/// What a DM partner is saved as.
pub(crate) const DIRECT: &str = "Direct Message";

/// The members listed of one server.
pub(crate) const GUILD_MEMBER_LIMIT: usize = 1000;
/// The members of each server a start records.
pub(crate) const SYNC_MEMBERS: usize = 100;
/// The members of its server a sent message records.
pub(crate) const SEND_MEMBERS: usize = 200;
/// The most servers an account can be in.
const MOST_SERVERS: usize = 200;
/// How many people stay who are only members of a server: what one start can record at most, so it never lets
/// somebody go it has just seen.
pub(crate) const MEMBER_LIMIT: usize = MOST_SERVERS * SYNC_MEMBERS;

/// How long a change waits for others before the file is written.
const GATHER: Duration = Duration::from_secs(1);
/// After a save the next one waits this many times as long as it took, at most [`LONGEST`].
const REST: u32 = 10;
/// The longest such wait, and the wait after a save that failed.
const LONGEST: Duration = Duration::from_secs(30);
/// How long quitting waits for the last save.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Somebody the interface saw.
pub(crate) struct Seen {
    pub id: u64,
    pub username: String,
    pub tag: String,
    pub avatar: String,
    /// Where: [`DIRECT`] or the server, which everyone seen there shares.
    pub place: Arc<str>,
}

pub(crate) struct SeenServer {
    pub id: u64,
    pub name: String,
    pub owner: Option<u64>,
    pub owner_tag: String,
    pub members: Vec<u64>,
}

/// What was seen at one moment.
#[derive(Default)]
pub(crate) struct Batch {
    pub at_ms: i64,
    pub people: Vec<Seen>,
    pub servers: Vec<SeenServer>,
    /// The people who are never let go.
    pub keep: HashSet<u64>,
    /// `keep` has every DM partner, friend and owner the account has now. Nobody is let go before such a batch.
    pub whole: bool,
}

/// A row of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Match {
    pub id: u64,
    pub username: String,
    pub tag: String,
    pub place: String,
}

#[derive(Default)]
pub(crate) struct Found {
    pub rows: Vec<Match>,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub users: usize,
    pub servers: usize,
    /// About how many bytes they take.
    pub bytes: usize,
    /// Moves on with every change.
    pub revision: u64,
}

struct Person {
    username: Box<str>,
    tag: Box<str>,
    avatar: Box<str>,
    place: Arc<str>,
    seen_ms: i64,
    kept: bool,
}

struct Server {
    name: Box<str>,
    owner: Option<u64>,
    owner_tag: Box<str>,
    /// Those seen last first.
    members: Vec<u64>,
}

/// What a batch did: nothing, only later times and other places, or something new.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Change {
    None,
    SeenAgain,
    New,
}

#[derive(Default)]
struct People {
    users: BTreeMap<u64, Person>,
    servers: BTreeMap<u64, Server>,
}

/// Puts `new` in the slot unless it is empty or there already.
fn put(slot: &mut Box<str>, new: &str) -> Change {
    if new.is_empty() || **slot == *new {
        return Change::None;
    }
    *slot = new.into();
    Change::New
}

impl People {
    fn see(&mut self, batch: Batch) -> Change {
        let mut change = Change::None;
        for seen in batch.people {
            if seen.id == 0 {
                continue;
            }
            let keep = batch.keep.contains(&seen.id);
            let Some(person) = self.users.get_mut(&seen.id) else {
                self.users.insert(
                    seen.id,
                    Person {
                        username: seen.username.into(),
                        tag: seen.tag.into(),
                        avatar: seen.avatar.into(),
                        place: seen.place,
                        seen_ms: batch.at_ms,
                        kept: keep,
                    },
                );
                change = Change::New;
                continue;
            };
            change = change
                .max(put(&mut person.username, &seen.username))
                .max(put(&mut person.tag, &seen.tag))
                .max(put(&mut person.avatar, &seen.avatar));
            // A DM partner stays one when a server they are in is seen after the DM.
            if person.place != seen.place && *person.place != *DIRECT {
                person.place = seen.place;
                change = change.max(Change::SeenAgain);
            }
            if batch.at_ms > person.seen_ms {
                person.seen_ms = batch.at_ms;
                change = change.max(Change::SeenAgain);
            }
        }
        for id in &batch.keep {
            if let Some(person) = self.users.get_mut(id)
                && !person.kept
            {
                person.kept = true;
                change = Change::New;
            }
        }
        for seen in batch.servers {
            change = change.max(self.see_server(seen));
        }
        change
    }

    fn see_server(&mut self, seen: SeenServer) -> Change {
        if seen.id == 0 {
            return Change::None;
        }
        let Some(server) = self.servers.get_mut(&seen.id) else {
            let mut members = seen.members;
            members.truncate(GUILD_MEMBER_LIMIT);
            self.servers.insert(
                seen.id,
                Server {
                    name: seen.name.into(),
                    owner: seen.owner,
                    owner_tag: seen.owner_tag.into(),
                    members,
                },
            );
            return Change::New;
        };
        let mut change = put(&mut server.name, &seen.name).max(put(&mut server.owner_tag, &seen.owner_tag));
        if seen.owner.is_some() && server.owner != seen.owner {
            server.owner = seen.owner;
            change = Change::New;
        }
        // A start knows few members of a server: the ones listed before stay behind them.
        let known: HashSet<u64> = server.members.iter().copied().collect();
        if seen.members.iter().any(|id| !known.contains(id)) {
            let mut members = seen.members;
            let now: HashSet<u64> = members.iter().copied().collect();
            members.extend(server.members.iter().filter(|id| !now.contains(id)));
            members.truncate(GUILD_MEMBER_LIMIT);
            server.members = members;
            change = Change::New;
        }
        change
    }

    /// The people who are only members of a server.
    fn plain_members(&self) -> usize {
        self.users.values().filter(|person| !person.kept).count()
    }

    /// Lets the members of servers past `limit` go, those seen longest ago first; whether there were any.
    fn trim(&mut self, limit: usize) -> bool {
        let mut members: Vec<(i64, u64)> = self
            .users
            .iter()
            .filter(|(_, person)| !person.kept)
            .map(|(id, person)| (person.seen_ms, *id))
            .collect();
        let over = members.len().saturating_sub(limit);
        if over == 0 {
            return false;
        }
        members.select_nth_unstable(over - 1);
        for (_, id) in &members[..over] {
            self.users.remove(id);
        }
        true
    }

    /// Adds what another copy holds. Of the same person or server the one seen last wins; `other`'s servers count as
    /// older.
    fn merge(&mut self, other: Self) {
        for (id, mut theirs) in other.users {
            if let Some(ours) = self.users.get_mut(&id) {
                theirs.kept |= ours.kept;
                ours.kept = theirs.kept;
                if theirs.seen_ms > ours.seen_ms {
                    *ours = theirs;
                }
            } else {
                self.users.insert(id, theirs);
            }
        }
        for (id, server) in other.servers {
            self.servers.entry(id).or_insert(server);
        }
    }

    /// The first `most` people the text is found in, those seen last first.
    fn search(&self, query: &str, most: usize) -> Vec<Match> {
        let query = query.trim().to_ascii_lowercase();
        let has = |text: &str| text.to_ascii_lowercase().contains(&query);
        let mut found: Vec<(Reverse<i64>, &str, u64, &Person)> = self
            .users
            .iter()
            .filter(|(id, person)| {
                query.is_empty()
                    || id.to_string().contains(&query)
                    || has(&person.username)
                    || has(&person.tag)
                    || has(&person.place)
            })
            .map(|(id, person)| (Reverse(person.seen_ms), &*person.username, *id, person))
            .collect();
        let order = |(seen, name, id, _): &(Reverse<i64>, &str, u64, &Person)| (*seen, name.to_string(), *id);
        if found.len() > most {
            found.select_nth_unstable_by(most, |a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
            found.truncate(most);
        }
        found.sort_by_cached_key(order);
        found
            .into_iter()
            .map(|(_, _, id, person)| Match {
                id,
                username: person.username.to_string(),
                tag: person.tag.to_string(),
                place: person.place.to_string(),
            })
            .collect()
    }

    fn bytes(&self) -> usize {
        let people: usize = self
            .users
            .values()
            .map(|person| person.username.len() + person.tag.len() + person.avatar.len())
            .sum();
        let servers: usize = self
            .servers
            .values()
            .map(|server| server.name.len() + server.owner_tag.len() + server.members.capacity() * size_of::<u64>())
            .sum();
        people
            + servers
            + self.users.len() * size_of::<(u64, Person)>()
            + self.servers.len() * size_of::<(u64, Server)>()
    }
}

/// A person as the file and Copy JSON have them.
#[derive(Serialize, Deserialize)]
struct SavedUser<'a> {
    id: Cow<'a, str>,
    username: Cow<'a, str>,
    tag: Cow<'a, str>,
    #[serde(default)]
    avatar: Cow<'a, str>,
    #[serde(default)]
    extra: Cow<'a, str>,
    #[serde(default)]
    updated_at_ms: i64,
    /// Never let go.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    kept: bool,
}

#[derive(Serialize, Deserialize)]
struct SavedGuild<'a> {
    id: Cow<'a, str>,
    name: Cow<'a, str>,
    #[serde(default)]
    owner_id: Cow<'a, str>,
    #[serde(default)]
    owner_tag: Cow<'a, str>,
    #[serde(default)]
    member_count: usize,
    #[serde(default)]
    members: Vec<Cow<'a, str>>,
}

struct Users<'a>(&'a BTreeMap<u64, Person>);
struct Guilds<'a>(&'a BTreeMap<u64, Server>);

impl Serialize for Users<'_> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_map(self.0.iter().map(|(id, person)| {
            let saved = SavedUser {
                id: id.to_string().into(),
                username: (&*person.username).into(),
                tag: (&*person.tag).into(),
                avatar: (&*person.avatar).into(),
                extra: (&*person.place).into(),
                updated_at_ms: person.seen_ms,
                kept: person.kept,
            };
            (id, saved)
        }))
    }
}

impl Serialize for Guilds<'_> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_map(self.0.iter().map(|(id, server)| {
            let saved = SavedGuild {
                id: id.to_string().into(),
                name: (&*server.name).into(),
                owner_id: server.owner.map_or_else(String::new, |id| id.to_string()).into(),
                owner_tag: (&*server.owner_tag).into(),
                member_count: server.members.len(),
                members: server.members.iter().map(|id| id.to_string().into()).collect(),
            };
            (id, saved)
        }))
    }
}

impl Serialize for People {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Whole<'a> {
            users: Users<'a>,
            guilds: Guilds<'a>,
        }
        Whole {
            users: Users(&self.users),
            guilds: Guilds(&self.servers),
        }
        .serialize(to)
    }
}

/// What a file or the old key held.
#[derive(Default)]
struct Reading {
    people: People,
    /// The texts of `Person::place`, each once.
    places: HashSet<Arc<str>>,
    /// Entries that are no person or server.
    skipped: usize,
    /// It ended early or stopped making sense.
    broken: bool,
}

impl Reading {
    /// Reads one entry at a time, so only one of them is held as a tree.
    fn take<'de, D: Deserializer<'de>>(&mut self, from: D) -> Result<(), D::Error> {
        from.deserialize_map(Whole(self))
    }

    /// The people who own a server that is listed stay, as they do in a new list.
    fn finish(&mut self) {
        for owner in self.people.servers.values().filter_map(|server| server.owner) {
            if let Some(person) = self.people.users.get_mut(&owner) {
                person.kept = true;
            }
        }
    }

    fn user(&mut self, value: Value) -> Option<()> {
        let user = SavedUser::deserialize(value).ok()?;
        let id = user.id.parse().ok()?;
        let place = match self.places.get(&*user.extra) {
            Some(place) => place.clone(),
            None => {
                let place: Arc<str> = user.extra.into();
                self.places.insert(place.clone());
                place
            }
        };
        let person = Person {
            username: user.username.into(),
            tag: user.tag.into(),
            avatar: user.avatar.into(),
            kept: user.kept || *place == *DIRECT,
            place,
            seen_ms: user.updated_at_ms,
        };
        self.people.users.insert(id, person);
        Some(())
    }

    fn guild(&mut self, value: Value) -> Option<()> {
        let guild = SavedGuild::deserialize(value).ok()?;
        let id = guild.id.parse().ok()?;
        let server = Server {
            name: guild.name.into(),
            owner: guild.owner_id.parse().ok(),
            owner_tag: guild.owner_tag.into(),
            members: guild
                .members
                .iter()
                .filter_map(|id| id.parse().ok())
                .take(GUILD_MEMBER_LIMIT)
                .collect(),
        };
        self.people.servers.insert(id, server);
        Some(())
    }
}

/// `{"users": {...}, "guilds": {...}}`.
struct Whole<'a>(&'a mut Reading);

impl<'de> Visitor<'de> for Whole<'_> {
    type Value = ();

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("saved people and servers")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            match key.as_str() {
                "users" => map.next_value_seed(Entries(self.0, Reading::user))?,
                "guilds" => map.next_value_seed(Entries(self.0, Reading::guild))?,
                _ => {
                    map.next_value::<IgnoredAny>()?;
                    self.0.skipped += 1;
                }
            }
        }
        Ok(())
    }
}

/// The entries of one of the two, each given to a function that says whether it was one.
struct Entries<'a>(&'a mut Reading, fn(&mut Reading, Value) -> Option<()>);

impl<'de> DeserializeSeed<'de> for Entries<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<(), D::Error> {
        from.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for Entries<'_> {
    type Value = ();

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("entries by id")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while map.next_key::<IgnoredAny>()?.is_some() {
            let value = map.next_value::<Value>()?;
            if (self.1)(self.0, value).is_none() {
                self.0.skipped += 1;
            }
        }
        Ok(())
    }
}

/// Reads the file; a missing or empty one has nobody.
fn read_file(path: &Path) -> io::Result<Reading> {
    let mut reading = Reading::default();
    let file = match crate::storage::retry(|| std::fs::File::open(path)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(reading),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() == 0 {
        return Ok(reading);
    }
    let mut from = serde_json::Deserializer::from_reader(BufReader::with_capacity(1 << 18, file));
    if let Err(error) = reading.take(&mut from).and_then(|()| from.end()) {
        if error.is_io() {
            return Err(error.into());
        }
        // Its text can quote the file.
        tracing::warn!(line = error.line(), column = error.column(), "the saved people's file is broken");
        reading.broken = true;
    }
    reading.finish();
    Ok(reading)
}

enum Job {
    See(Batch),
    Clear,
    Search(String, usize, oneshot::Sender<Found>),
    Text(oneshot::Sender<String>),
    /// Answers once everything sent before it was done.
    Reached(oneshot::Sender<()>),
    Flush(mpsc::Sender<()>),
    Close,
}

/// The saved people, held by their thread until this is dropped.
pub(crate) struct Store {
    jobs: Sender<Job>,
    counts: Arc<Mutex<Counts>>,
    worker: Option<JoinHandle<()>>,
}

/// The threads there are, for [`flush_all`].
static OPEN: Mutex<Vec<Sender<Job>>> = Mutex::new(Vec::new());

/// Writes what is still to be written, before the program ends. Any thread may call it.
pub(crate) fn flush_all() {
    let open = std::mem::take(&mut *OPEN.lock().unwrap_or_else(PoisonError::into_inner));
    let (done, wait) = mpsc::channel();
    let asked = open.iter().filter(|jobs| jobs.send(Job::Flush(done.clone())).is_ok()).count();
    drop(done);
    let deadline = Instant::now() + FLUSH_TIMEOUT;
    for _ in 0..asked {
        if wait.recv_timeout(deadline.saturating_duration_since(Instant::now())).is_err() {
            break;
        }
    }
    OPEN.lock().unwrap_or_else(PoisonError::into_inner).extend(open);
}

impl Store {
    /// Starts reading the people of `path`, once the thread `after` (of the store before, see [`Self::close`]) is
    /// done. `old_key` is taken over from `storage.json`. Without `write` the file is read and never written, and the
    /// key stays.
    pub(crate) fn open(
        path: Option<PathBuf>,
        write: bool,
        old_key: &'static str,
        after: Option<JoinHandle<()>>,
    ) -> Self {
        let (jobs, queue) = mpsc::channel();
        let counts = Arc::new(Mutex::new(Counts::default()));
        let mut worker = Worker {
            write: write && path.is_some(),
            path,
            people: People::default(),
            unread: true,
            cleared: false,
            whole: false,
            old_key,
            takes_over: false,
            written_ms: 0,
            due: None,
            not_before: Instant::now(),
            counts: counts.clone(),
        };
        let spawned = std::thread::Builder::new()
            .name("remembered-people".to_owned())
            .spawn(move || {
                if let Some(before) = after {
                    let _ = before.join();
                }
                worker.run(&queue);
            });
        let worker = match spawned {
            Ok(worker) => {
                let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
                // A thread that has ended takes no jobs.
                open.retain(|jobs| jobs.send(Job::Reached(oneshot::channel().0)).is_ok());
                open.push(jobs.clone());
                Some(worker)
            }
            Err(error) => {
                tracing::warn!(%error, "the saved people have no thread; they are neither read nor written");
                None
            }
        };
        Self { jobs, counts, worker }
    }

    /// Writes what is still to be written and lets the memory go. The thread it returns ends after that.
    pub(crate) fn close(mut self) -> Option<JoinHandle<()>> {
        self.worker.take()
    }

    pub(crate) fn counts(&self) -> Counts {
        *self.counts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn see(&self, batch: Batch) {
        let _ = self.jobs.send(Job::See(batch));
    }

    pub(crate) fn clear(&self) {
        let _ = self.jobs.send(Job::Clear);
    }

    /// The first `most` people the text is found in, those seen last first.
    pub(crate) fn search(&self, query: String, most: usize) -> oneshot::Receiver<Found> {
        self.ask(|answer| Job::Search(query, most, answer))
    }

    /// Everything as readable JSON.
    pub(crate) fn text(&self) -> oneshot::Receiver<String> {
        self.ask(Job::Text)
    }

    /// Resolves once everything asked for before is done.
    pub(crate) fn reached(&self) -> oneshot::Receiver<()> {
        self.ask(Job::Reached)
    }

    fn ask<T>(&self, job: impl FnOnce(oneshot::Sender<T>) -> Job) -> oneshot::Receiver<T> {
        let (answer, wait) = oneshot::channel();
        let _ = self.jobs.send(job(answer));
        wait
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let _ = self.jobs.send(Job::Close);
    }
}

struct Worker {
    path: Option<PathBuf>,
    write: bool,
    people: People,
    /// The file is not read yet, or could not be: it is not written over.
    unread: bool,
    /// Everything was cleared while the file was unread.
    cleared: bool,
    /// A batch with everyone who stays was seen.
    whole: bool,
    old_key: &'static str,
    /// The old key goes once the file is written.
    takes_over: bool,
    written_ms: i64,
    due: Option<Instant>,
    not_before: Instant,
    counts: Arc<Mutex<Counts>>,
}

impl Worker {
    fn run(&mut self, jobs: &mpsc::Receiver<Job>) {
        self.read();
        self.take_over();
        self.publish();
        loop {
            let left = self.due.map(|due| due.saturating_duration_since(Instant::now()));
            let job = match left {
                Some(Duration::ZERO) => Err(RecvTimeoutError::Timeout),
                Some(left) => jobs.recv_timeout(left),
                None => jobs.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match job {
                Ok(Job::See(batch)) => self.see(batch),
                Ok(Job::Clear) => {
                    self.people = People::default();
                    self.cleared = self.unread;
                    if let Some(path) = self.path.as_deref().filter(|_| self.write) {
                        let _ = crate::storage::retry(|| match std::fs::remove_file(path.with_file_name(WHOLE_FILE)) {
                            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                            result => result,
                        });
                    }
                    self.schedule();
                    self.publish();
                }
                Ok(Job::Search(query, most, answer)) => {
                    let _ = answer.send(Found {
                        rows: self.people.search(&query, most),
                        revision: self.counts.lock().unwrap_or_else(PoisonError::into_inner).revision,
                    });
                }
                Ok(Job::Text(answer)) => {
                    let _ = answer.send(serde_json::to_string_pretty(&self.people).unwrap_or_default());
                }
                Ok(Job::Reached(answer)) => {
                    let _ = answer.send(());
                }
                Ok(Job::Flush(done)) => {
                    self.save_due();
                    let _ = done.send(());
                }
                Err(RecvTimeoutError::Timeout) => self.save(),
                Ok(Job::Close) | Err(RecvTimeoutError::Disconnected) => {
                    self.save_due();
                    return;
                }
            }
        }
    }

    fn see(&mut self, batch: Batch) {
        self.whole |= batch.whole;
        let at_ms = batch.at_ms;
        let mut change = self.people.see(batch);
        if self.whole && self.people.plain_members() > MEMBER_LIMIT && self.keep_whole_list() {
            self.people.trim(MEMBER_LIMIT);
            change = Change::New;
        }
        match change {
            Change::None => return,
            Change::SeenAgain if at_ms.saturating_sub(self.written_ms) < DAY_MS => {}
            Change::SeenAgain | Change::New => self.schedule(),
        }
        self.publish();
    }

    /// Keeps the list with everyone in it beside the file unless that was done before; whether people may go now.
    fn keep_whole_list(&self) -> bool {
        let Some(path) = self.path.as_deref().filter(|_| self.write) else {
            return true;
        };
        // What the file holds is not in the list yet.
        if self.unread {
            return false;
        }
        let copy = path.with_file_name(WHOLE_FILE);
        if copy.exists() {
            return true;
        }
        let kept = crate::storage::replace_file(&copy, |out| Ok(serde_json::to_writer(out, &self.people)?));
        if let Err(error) = &kept {
            tracing::warn!(%error, "the whole list of saved people could not be kept; nobody is let go");
        }
        kept.is_ok()
    }

    fn schedule(&mut self) {
        if self.write && self.due.is_none() {
            self.due = Some((Instant::now() + GATHER).max(self.not_before));
        }
    }

    fn publish(&self) {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        *counts = Counts {
            users: self.people.users.len(),
            servers: self.people.servers.len(),
            bytes: self.people.bytes(),
            revision: counts.revision + 1,
        };
    }

    /// Reads the file and puts what was seen meanwhile over it.
    fn read(&mut self) {
        let Some(path) = &self.path else {
            self.unread = false;
            return;
        };
        let read = read_file(path).and_then(|reading| {
            let damaged = reading.broken || reading.skipped > 0;
            if damaged && self.write {
                crate::storage::keep_broken_copy(path)?;
            }
            Ok((reading.people, damaged))
        });
        match read {
            Ok((people, damaged)) => {
                self.unread = false;
                self.written_ms = std::fs::metadata(path)
                    .and_then(|file| file.modified())
                    .map_or(0, |at| chrono::DateTime::<chrono::Utc>::from(at).timestamp_millis());
                if !std::mem::take(&mut self.cleared) {
                    self.people.merge(people);
                }
                if damaged {
                    self.schedule();
                }
            }
            Err(error) => tracing::warn!(%error, "the saved people could not be read; their file stays as it is"),
        }
    }

    /// Takes in what an earlier version kept in `storage.json`. The key stays there when something in it was not
    /// understood.
    fn take_over(&mut self) {
        let Some(old) = crate::storage::shared(self.old_key) else {
            return;
        };
        let mut reading = Reading::default();
        reading.broken = reading.take(&*old).is_err();
        reading.finish();
        self.people.merge(reading.people);
        self.takes_over = !reading.broken && reading.skipped == 0;
        self.schedule();
    }

    fn save_due(&mut self) {
        if self.due.is_some() {
            self.save();
        }
    }

    fn save(&mut self) {
        let began = Instant::now();
        if self.unread {
            self.read();
        }
        let saved = match &self.path {
            _ if self.unread => Err(io::Error::other("the file could not be read")),
            Some(path) => {
                crate::storage::replace_file(path, |out| Ok(serde_json::to_writer(out, &self.people)?))
            }
            None => Ok(()),
        };
        let now = Instant::now();
        match saved {
            Ok(()) => {
                self.due = None;
                self.written_ms = chrono::Utc::now().timestamp_millis();
                self.not_before = now + ((now - began) * REST).min(LONGEST);
                if std::mem::take(&mut self.takes_over) {
                    crate::storage::remove(self.old_key);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "the saved people could not be written");
                self.due = Some(now + LONGEST);
            }
        }
    }
}

#[cfg(test)]
mod tests;
