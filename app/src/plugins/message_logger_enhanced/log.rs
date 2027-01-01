//! MessageLoggerEnhanced's log (the original's IndexedDB `MessageLoggerIDB`): the records of `messages.json`, held
//! in memory with each message as compact JSON, found by id, by channel and by time. A thread of its own reads the
//! file and writes it, so no caller waits for the disk: a change is written about a second later together with those
//! that follow it, and at once by [`flush_all`] and [`Log::close`]. The file is `{"messages": [...]}` with one record
//! per line, which every earlier version and the import read.
//!
//! What is logged or removed before the file was read is put over what the file holds. A file that cannot be read is
//! left alone and tried again with every save. One that is cut or broken is copied beside itself first; the records
//! before the break stay in the log.

use super::{Record, Status};
use dc_state::Id;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// How long a change waits for others before the file is written.
const GATHER: Duration = Duration::from_secs(1);
/// A large log is written less often: after a save the next one waits this many times as long as it took.
const REST: u32 = 10;
/// The longest such wait, and the wait after a save that failed.
const LONGEST: Duration = Duration::from_secs(30);
/// How long quitting waits for the last save.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// A record as it is held. The message is parsed again when it is drawn, put back or searched.
#[derive(Clone)]
struct Held {
    channel: Id,
    /// The message's time in microseconds; the lowest number for a message without one, so it counts as the oldest.
    time: i64,
    status: Status,
    text: Arc<str>,
}

impl Held {
    fn of(record: &Record) -> Self {
        Self {
            channel: record.channel,
            time: chrono::DateTime::parse_from_rfc3339(record.timestamp())
                .map_or(i64::MIN, |at| at.timestamp_micros()),
            status: record.status,
            text: record.message.to_string().into(),
        }
    }

    fn message(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_default()
    }

    fn record(&self, id: Id) -> Record {
        Record {
            id,
            channel: self.channel,
            status: self.status,
            message: self.message(),
        }
    }
}

/// The records by id, with what finds a channel's and the oldest.
#[derive(Default)]
pub(crate) struct Records {
    by_id: BTreeMap<Id, Held>,
    by_channel: BTreeSet<(Id, Id)>,
    by_time: BTreeMap<(i64, Id), Status>,
    counts: [usize; 3],
    text_bytes: usize,
}

impl Records {
    pub(crate) fn len(&self) -> usize {
        self.by_id.len()
    }

    fn insert(&mut self, id: Id, held: Held) {
        self.remove(id);
        self.by_channel.insert((held.channel, id));
        self.by_time.insert((held.time, id), held.status);
        self.counts[held.status as usize] += 1;
        self.text_bytes += held.text.len();
        self.by_id.insert(id, held);
    }

    fn remove(&mut self, id: Id) -> bool {
        let Some(held) = self.by_id.remove(&id) else {
            return false;
        };
        self.by_channel.remove(&(held.channel, id));
        self.by_time.remove(&(held.time, id));
        self.counts[held.status as usize] -= 1;
        self.text_bytes -= held.text.len();
        true
    }

    /// `messageLimit`: the oldest records past it go. As in the original, a log at least twice as long stays whole,
    /// which is what keeps an import that is longer than the limit.
    fn trim(&mut self, limit: usize) {
        let over = self.len().saturating_sub(limit);
        if limit == 0 || over >= limit {
            return;
        }
        for _ in 0..over {
            if let Some((&(_, id), _)) = self.by_time.first_key_value() {
                self.remove(id);
            }
        }
    }

    /// The records in the order of their ids.
    fn all(&self) -> Vec<(Id, Held)> {
        self.by_id.iter().map(|(id, held)| (*id, held.clone())).collect()
    }

    fn bytes(&self) -> usize {
        // The two counters in front of each text.
        const COUNTERS: usize = 2 * size_of::<usize>();
        let each = size_of::<(Id, Held)>()
            + size_of::<(Id, Id)>()
            + size_of::<((i64, Id), Status)>()
            + COUNTERS;
        self.text_bytes + self.len() * each
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Load {
    Pending,
    Done,
    /// The file is there but could not be read: it is not written over.
    Failed,
}

struct State {
    records: Records,
    load: Load,
    /// Until the file is read: the records to take out of it, or all of them.
    removed: HashSet<Id>,
    cleared: bool,
    /// The limit of the last record added, for the file's records once they are in.
    limit: usize,
    /// Counts everything that changes what the log holds.
    revision: u64,
    /// Counts the changes to write, and how many of them the file has.
    changes: u64,
    written: u64,
    failures: u64,
    due: Option<Instant>,
    not_before: Instant,
    hurry: bool,
    closing: bool,
    waiting: Vec<oneshot::Sender<()>>,
}

struct Shared {
    path: Option<PathBuf>,
    write: bool,
    state: Mutex<State>,
    changed: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
}

/// The open log; a copy is the same log.
#[derive(Clone)]
pub(crate) struct Log(Arc<Shared>);

/// Every log with a thread, for [`flush_all`].
static OPEN: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// Writes what is still to be written, before the program ends. Any thread may call it.
pub(crate) fn flush_all() {
    let open: Vec<Arc<Shared>> = OPEN
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter_map(Weak::upgrade)
        .collect();
    for shared in open {
        shared.flush();
    }
}

/// What the list of the log view shows.
#[derive(Default)]
pub(crate) struct Found {
    pub records: Vec<Record>,
    /// Every record that passed, those not in `records` too.
    pub ids: Vec<Id>,
    /// How many there are to show in all.
    pub total: usize,
}

impl Log {
    /// The log of `path`, whose file starts being read. `clear` starts with an empty one instead. `after`: the thread
    /// of the log that was closed before (see [`Log::close`]), which finishes first. Without a path it is in memory
    /// only; without `write` the file is read and never written.
    pub(crate) fn open(
        path: Option<PathBuf>,
        write: bool,
        clear: bool,
        after: Option<JoinHandle<()>>,
    ) -> Self {
        let in_memory = path.is_none();
        let write = write && !in_memory;
        let shared = Arc::new(Shared {
            path,
            write,
            state: Mutex::new(State {
                records: Records::default(),
                load: if in_memory || clear { Load::Done } else { Load::Pending },
                removed: HashSet::new(),
                cleared: false,
                limit: 0,
                revision: 0,
                changes: u64::from(clear && write),
                written: 0,
                failures: 0,
                due: None,
                not_before: Instant::now(),
                hurry: false,
                closing: false,
                waiting: Vec::new(),
            }),
            changed: Condvar::new(),
            worker: Mutex::new(None),
        });
        if in_memory {
            return Self(shared);
        }
        let own = shared.clone();
        let spawned = std::thread::Builder::new()
            .name("message-log".to_owned())
            .spawn(move || own.work(after));
        match spawned {
            Ok(worker) => {
                *shared.worker.lock().unwrap_or_else(PoisonError::into_inner) = Some(worker);
                let mut open = OPEN.lock().unwrap_or_else(PoisonError::into_inner);
                open.retain(|known| known.strong_count() > 0);
                open.push(Arc::downgrade(&shared));
            }
            Err(error) => {
                tracing::warn!(%error, "the message log has no thread; it is neither read nor written");
                shared.lock().load = Load::Failed;
            }
        }
        Self(shared)
    }

    /// Writes what is still to be written and lets the memory go once every copy is dropped. The thread it returns
    /// ends when the file is as it should be.
    pub(crate) fn close(&self) -> Option<JoinHandle<()>> {
        self.0.lock().closing = true;
        self.0.changed.notify_all();
        self.0.worker.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// Resolves once the file was read, or could not be; `None` when that is past.
    pub(crate) fn reading(&self) -> Option<oneshot::Receiver<()>> {
        let mut state = self.0.lock();
        (state.load == Load::Pending).then(|| {
            let (done, wait) = oneshot::channel();
            state.waiting.push(done);
            wait
        })
    }

    /// The file's records are in.
    pub(crate) fn is_read(&self) -> bool {
        self.0.lock().load == Load::Done
    }

    /// Moves on with every change of what the log holds.
    pub(crate) fn revision(&self) -> u64 {
        self.0.lock().revision
    }

    pub(crate) fn len(&self) -> usize {
        self.0.lock().records.len()
    }

    /// The number of records and about how many bytes they take.
    pub(crate) fn size(&self) -> (usize, usize) {
        let state = self.0.lock();
        (state.records.len(), state.records.bytes())
    }

    pub(crate) fn contains(&self, id: Id) -> bool {
        self.0.lock().records.by_id.contains_key(&id)
    }

    pub(crate) fn get(&self, id: Id) -> Option<Record> {
        let held = self.0.lock().records.by_id.get(&id).cloned()?;
        Some(held.record(id))
    }

    /// `addMessage`: the record is put, replacing an earlier one; then the records up to `expire`'s time go whose
    /// channel it names, and the oldest past `limit`.
    pub(crate) fn add(&self, record: &Record, limit: usize, expire: Option<(i64, &dyn Fn(Id) -> bool)>) {
        let held = Held::of(record);
        self.0.change(|state| {
            state.records.insert(record.id, held);
            if let Some((until, channel_goes)) = expire {
                let gone: Vec<Id> = state
                    .records
                    .by_time
                    .range(..=(until, Id::MAX))
                    .map(|((_, id), _)| *id)
                    .filter(|id| {
                        let held = state.records.by_id.get(id);
                        held.is_some_and(|held| channel_goes(held.channel))
                    })
                    .collect();
                for id in gone {
                    state.records.remove(id);
                }
            }
            state.limit = limit;
            state.records.trim(limit);
            true
        });
    }

    /// Changes a record's message; `edit` says whether it did.
    pub(crate) fn edit(&self, id: Id, edit: impl FnOnce(&mut Value) -> bool) {
        let Some(mut record) = self.get(id) else {
            return;
        };
        if !edit(&mut record.message) {
            return;
        }
        let held = Held::of(&record);
        self.0.change(|state| {
            let known = state.records.by_id.contains_key(&id);
            if known {
                state.records.insert(id, held);
            }
            known
        });
    }

    /// Takes records out; whether one was there.
    pub(crate) fn remove(&self, ids: &[Id]) -> bool {
        self.0.change(|state| {
            let mut any = false;
            for id in ids {
                any |= state.records.remove(*id);
                if state.load != Load::Done {
                    state.removed.insert(*id);
                    any = true;
                }
            }
            any
        })
    }

    pub(crate) fn clear(&self) {
        self.replace(Records::default());
    }

    /// Puts other records in the place of all, the file's too.
    pub(crate) fn replace(&self, records: Records) {
        let mut records = records;
        self.0.change(|state| {
            std::mem::swap(&mut state.records, &mut records);
            state.cleared = state.load != Load::Done;
            state.removed.clear();
            true
        });
        // The old records are let go here, without holding the others up.
        drop(records);
    }

    /// A channel's deleted and ghost-pinging messages with an id from `low` to `high`, both included.
    pub(crate) fn deleted_between(&self, channel: Id, low: Id, high: Id) -> Vec<Record> {
        if low > high {
            return Vec::new();
        }
        let held: Vec<(Id, Held)> = {
            let state = self.0.lock();
            let records = &state.records;
            records
                .by_channel
                .range((channel, low)..=(channel, high))
                .filter_map(|(_, id)| Some((*id, records.by_id.get(id)?)))
                .filter(|(_, held)| held.status != Status::Edited)
                .map(|(id, held)| (id, held.clone()))
                .collect()
        };
        held.iter().map(|(id, held)| held.record(*id)).collect()
    }

    /// Those of these messages that were logged as edited.
    pub(crate) fn edited(&self, ids: impl IntoIterator<Item = Id>) -> Vec<Record> {
        let held: Vec<(Id, Held)> = {
            let state = self.0.lock();
            ids.into_iter()
                .filter_map(|id| Some((id, state.records.by_id.get(&id)?)))
                .filter(|(_, held)| held.status == Status::Edited)
                .map(|(id, held)| (id, held.clone()))
                .collect()
        };
        held.iter().map(|(id, held)| held.record(*id)).collect()
    }

    /// The channels that have a record.
    pub(crate) fn channels(&self) -> HashSet<Id> {
        let state = self.0.lock();
        let mut channels = HashSet::new();
        let mut from = 0;
        while let Some((channel, _)) = state.records.by_channel.range((from, 0)..).next() {
            channels.insert(*channel);
            let Some(next) = channel.checked_add(1) else {
                break;
            };
            from = next;
        }
        channels
    }

    /// The first `shown` records of a status by time. With `passes`, every message is parsed and asked: not for the
    /// interface thread.
    pub(crate) fn list(
        &self,
        status: Status,
        newest_first: bool,
        shown: usize,
        passes: Option<&dyn Fn(&Value) -> bool>,
    ) -> Found {
        let most = if passes.is_some() { usize::MAX } else { shown };
        let (held, count) = {
            let state = self.0.lock();
            let records = &state.records;
            let count = records.counts[status as usize];
            let held_of = |((_, id), of): (&(i64, Id), &Status)| {
                if *of != status {
                    return None;
                }
                Some((*id, records.by_id.get(id)?.clone()))
            };
            let ordered = records.by_time.iter();
            let held: Vec<(Id, Held)> = if newest_first {
                ordered.rev().filter_map(held_of).take(most.min(count)).collect()
            } else {
                ordered.filter_map(held_of).take(most.min(count)).collect()
            };
            (held, count)
        };
        let Some(passes) = passes else {
            return Found {
                ids: held.iter().map(|(id, _)| *id).collect(),
                records: held.iter().map(|(id, held)| held.record(*id)).collect(),
                total: count,
            };
        };
        let mut found = Found::default();
        for (id, held) in &held {
            let record = held.record(*id);
            if passes(&record.message) {
                found.ids.push(*id);
                if found.records.len() < shown {
                    found.records.push(record);
                }
            }
        }
        found.total = found.ids.len();
        found
    }

    /// `exportLogs`: writes the records to a file of the same form.
    pub(crate) fn export(&self, path: &Path) -> io::Result<()> {
        let records = self.0.lock().records.all();
        write_file(path, &records)
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs a change and has it written when it says there was one.
    fn change(&self, run: impl FnOnce(&mut State) -> bool) -> bool {
        let mut state = self.lock();
        let changed = run(&mut state);
        if changed {
            state.revision += 1;
            if self.write {
                state.changes += 1;
                if state.due.is_none() {
                    state.due = Some((Instant::now() + GATHER).max(state.not_before));
                    self.changed.notify_all();
                }
            }
        }
        changed
    }

    fn work(&self, after: Option<JoinHandle<()>>) {
        if let Some(before) = after {
            let _ = before.join();
        }
        if self.lock().load == Load::Pending {
            self.read();
        }
        loop {
            {
                let mut state = self.lock();
                loop {
                    if state.changes == state.written {
                        if state.closing {
                            return;
                        }
                        state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
                        continue;
                    }
                    let left = state.due.map_or(Duration::ZERO, |due| due.saturating_duration_since(Instant::now()));
                    if state.hurry || state.closing || left.is_zero() {
                        break;
                    }
                    state = self
                        .changed
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
                state.hurry = false;
            }
            let began = Instant::now();
            let saved = self.save();
            let now = Instant::now();
            let mut state = self.lock();
            match saved {
                Ok(changes) => {
                    state.written = changes;
                    state.not_before = now + (began.elapsed() * REST).min(LONGEST);
                    let next = (now + GATHER).max(state.not_before);
                    state.due = (state.changes != changes).then_some(next);
                }
                Err(error) => {
                    tracing::warn!(%error, "the message log could not be written");
                    state.failures += 1;
                    state.due = Some(now + LONGEST);
                    if state.closing {
                        self.changed.notify_all();
                        return;
                    }
                }
            }
            self.changed.notify_all();
        }
    }

    /// Reads the file and puts what happened meanwhile over it. False when it cannot be read.
    fn read(&self) -> bool {
        let Some(path) = &self.path else {
            return true;
        };
        let read = read_file(path).and_then(|reading| {
            if self.write && reading.is_damaged() {
                crate::storage::keep_broken_copy(path)?;
            }
            Ok(reading)
        });
        let (done, waiting, _old) = {
            let mut state = self.lock();
            let (done, old) = match read {
                Ok(reading) => {
                    let damaged = reading.is_damaged();
                    let mut records = reading.records;
                    let mut old = Records::default();
                    if std::mem::take(&mut state.cleared) {
                        std::mem::swap(&mut old, &mut records);
                    }
                    for id in std::mem::take(&mut state.removed) {
                        records.remove(id);
                    }
                    let logged = std::mem::replace(&mut state.records, records);
                    let any = !logged.by_id.is_empty();
                    for (id, held) in logged.by_id {
                        state.records.insert(id, held);
                    }
                    if any {
                        let limit = state.limit;
                        state.records.trim(limit);
                    }
                    if damaged && self.write {
                        state.changes += 1;
                    }
                    state.load = Load::Done;
                    state.revision += 1;
                    (true, old)
                }
                Err(error) => {
                    tracing::warn!(%error, "the message log could not be read; its file stays as it is");
                    state.load = Load::Failed;
                    (false, Records::default())
                }
            };
            (done, std::mem::take(&mut state.waiting), old)
        };
        for waiting in waiting {
            let _ = waiting.send(());
        }
        done
    }

    /// Writes the file; how many changes it has then.
    fn save(&self) -> io::Result<u64> {
        let Some(path) = &self.path else {
            return Ok(self.lock().changes);
        };
        if self.lock().load != Load::Done && !self.read() {
            return Err(io::Error::other("the file could not be read"));
        }
        let (records, changes) = {
            let state = self.lock();
            (state.records.all(), state.changes)
        };
        write_file(path, &records)?;
        Ok(changes)
    }

    fn flush(&self) {
        let mut state = self.lock();
        let (target, failures) = (state.changes, state.failures);
        if state.written >= target {
            return;
        }
        state.hurry = true;
        self.changed.notify_all();
        let deadline = Instant::now() + FLUSH_TIMEOUT;
        while state.written < target && state.failures == failures {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = self
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

fn write_file(path: &Path, records: &[(Id, Held)]) -> io::Result<()> {
    crate::storage::replace_file(path, |out| {
        out.write_all(b"{\"messages\": [")?;
        for (index, (id, held)) in records.iter().enumerate() {
            write!(
                out,
                "{}\n{{\"message_id\":\"{id}\",\"channel_id\":\"{}\",\"status\":\"{}\",\"message\":{}}}",
                if index == 0 { "" } else { "," },
                held.channel,
                held.status.as_str(),
                held.text
            )?;
        }
        out.write_all(b"\n]}\n")
    })
}

/// What a log file held.
#[derive(Default)]
struct Reading {
    records: Records,
    /// Things in it that are no record.
    skipped: usize,
    /// It ended early or stopped making sense.
    broken: bool,
}

impl Reading {
    /// Writing the records back would lose something.
    fn is_damaged(&self) -> bool {
        self.broken || self.skipped > 0
    }
}

/// Reads a log file record by record, so only one of them is held as a tree. A missing or empty one has no records.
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
    let end = Whole(&mut reading)
        .deserialize(&mut from)
        .and_then(|()| from.end());
    if let Err(error) = end {
        if error.is_io() {
            return Err(error.into());
        }
        // Its text can quote the file.
        tracing::warn!(line = error.line(), column = error.column(), "a message log file is broken");
        reading.broken = true;
    }
    Ok(reading)
}

/// The records of a file to import: a log or an export; `None` when it is neither or has none.
pub(crate) fn import(path: &Path) -> Option<Records> {
    let reading = read_file(path).ok()?;
    (!reading.broken && reading.records.len() > 0).then_some(reading.records)
}

/// `{"messages": [...]}`, or the list alone.
struct Whole<'a>(&'a mut Reading);

impl<'de> DeserializeSeed<'de> for Whole<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<(), D::Error> {
        from.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Whole<'_> {
    type Value = ();

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("a message log")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            if key == "messages" {
                map.next_value_seed(List(self.0))?;
            } else {
                map.next_value::<IgnoredAny>()?;
                self.0.skipped += 1;
            }
        }
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, list: A) -> Result<(), A::Error> {
        List(self.0).visit_seq(list)
    }
}

struct List<'a>(&'a mut Reading);

impl<'de> DeserializeSeed<'de> for List<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<(), D::Error> {
        from.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for List<'_> {
    type Value = ();

    fn expecting(&self, out: &mut std::fmt::Formatter) -> std::fmt::Result {
        out.write_str("a list of records")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<(), A::Error> {
        while let Some(value) = list.next_element::<Value>()? {
            match Record::from_value(value) {
                Some(record) => self.0.records.insert(record.id, Held::of(&record)),
                None => self.0.skipped += 1,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
