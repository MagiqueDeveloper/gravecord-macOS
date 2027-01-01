use super::*;
use serde_json::json;

/// A folder of this test alone, removed at its end.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gravecord-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self) -> PathBuf {
        self.0.join("messages.json")
    }

    fn open(&self) -> Log {
        Log::open(Some(self.file()), true, false, None)
    }

    /// The copies kept of a damaged file.
    fn copies(&self) -> Vec<Vec<u8>> {
        std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.file_name().unwrap().to_str().unwrap().contains("broken"))
            .map(|path| std::fs::read(path).unwrap())
            .collect()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An invented record: the id is the minute it was sent in.
fn record(id: Id, channel: Id, status: Status) -> Record {
    Record {
        id,
        channel,
        status,
        message: json!({
            "id": id.to_string(),
            "channel_id": channel.to_string(),
            "content": format!("invented {id}"),
            "timestamp": format!("2026-01-01T{:02}:{:02}:00.000000+00:00", id / 60, id % 60),
        }),
    }
}

/// The file as earlier versions wrote it.
fn old_form(records: &[Record]) -> Vec<u8> {
    let messages: Vec<Value> = records
        .iter()
        .map(|record| {
            json!({
                "message_id": record.id.to_string(),
                "channel_id": record.channel.to_string(),
                "status": record.status.as_str(),
                "message": record.message,
            })
        })
        .collect();
    serde_json::to_vec_pretty(&json!({ "messages": messages })).unwrap()
}

/// The file as earlier versions read it: the whole of it as one value.
fn read_whole(path: &Path) -> Vec<Record> {
    let value: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    value["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|record| Record::from_value(record.clone()))
        .collect()
}

fn ids(path: &Path) -> Vec<Id> {
    read_whole(path).iter().map(|record| record.id).collect()
}

fn close(log: Log) {
    let worker = log.close();
    drop(log);
    worker.unwrap().join().unwrap();
}

fn wait_read(log: &Log) {
    if let Some(reading) = log.reading() {
        reading.blocking_recv().unwrap();
    }
}

#[test]
fn a_log_comes_back_as_it_was_written() {
    let dir = Scratch::new("round");
    let records = [record(1, 7, Status::Deleted), record(2, 8, Status::Edited), record(3, 7, Status::GhostPinged)];
    std::fs::write(dir.file(), old_form(&records)).unwrap();
    let log = dir.open();
    wait_read(&log);
    assert!(log.is_read());
    assert_eq!(log.len(), 3);
    log.add(&record(4, 9, Status::Deleted), 0, None);
    close(log);
    let mut all = records.to_vec();
    all.push(record(4, 9, Status::Deleted));
    assert_eq!(read_whole(&dir.file()), all);
    assert!(dir.copies().is_empty());
    // An export, and a list without the object around it, are read too.
    let log = dir.open();
    wait_read(&log);
    let export = dir.0.join("export.json");
    log.export(&export).unwrap();
    close(log);
    assert_eq!(import(&export).unwrap().len(), 4);
    std::fs::write(&export, r#"[{"message": {"id": "5", "channel_id": "6", "deleted": true}}]"#).unwrap();
    assert_eq!(import(&export).unwrap().by_id[&5].status, Status::Deleted);
    std::fs::write(&export, r#"{"messages": []}"#).unwrap();
    assert!(import(&export).is_none());
}

#[test]
fn what_happens_while_the_file_is_read_is_kept() {
    let dir = Scratch::new("meanwhile");
    std::fs::write(dir.file(), old_form(&[1, 2, 3].map(|id| record(id, 7, Status::Deleted)))).unwrap();
    // The thread that is to finish first holds the reading up until everything below was said.
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let before = std::thread::spawn(move || {
        let _ = wait.recv();
    });
    let log = Log::open(Some(dir.file()), true, false, Some(before));
    let mut edited = record(2, 7, Status::Edited);
    edited.message["content"] = json!("newer");
    log.add(&edited, 0, None);
    log.add(&record(4, 7, Status::Deleted), 0, None);
    log.remove(&[3]);
    assert!(!log.is_read());
    assert_eq!(log.len(), 2);
    go.send(()).unwrap();
    wait_read(&log);
    assert_eq!(log.len(), 3);
    assert_eq!(log.get(2), Some(edited));
    assert!(log.contains(1) && log.contains(4) && !log.contains(3));
    close(log);
    assert_eq!(ids(&dir.file()), [1, 2, 4]);
}

#[test]
fn a_log_cleared_while_the_file_is_read_stays_cleared() {
    let dir = Scratch::new("cleared");
    std::fs::write(dir.file(), old_form(&[record(1, 7, Status::Deleted)])).unwrap();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let before = std::thread::spawn(move || {
        let _ = wait.recv();
    });
    let log = Log::open(Some(dir.file()), true, false, Some(before));
    log.add(&record(2, 7, Status::Deleted), 0, None);
    log.clear();
    log.add(&record(3, 7, Status::Deleted), 0, None);
    go.send(()).unwrap();
    close(log);
    assert_eq!(ids(&dir.file()), [3]);
}

#[test]
fn a_file_that_cannot_be_read_is_not_written_over() {
    let dir = Scratch::new("unreadable");
    // A folder in the file's place cannot be read, nor replaced.
    std::fs::create_dir(dir.file()).unwrap();
    std::fs::write(dir.file().join("inside"), "stays").unwrap();
    let log = dir.open();
    wait_read(&log);
    assert!(!log.is_read());
    log.add(&record(2, 7, Status::Deleted), 0, None);
    // The save that comes by itself, not a flush: one asked for while that one runs starts another, which could find
    // no file at all between the two steps below. After a failed save the next one is a long time off.
    let begun = Instant::now();
    while log.0.lock().failures == 0 {
        assert!(begun.elapsed() < Duration::from_secs(30), "no save was tried");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(std::fs::read(dir.file().join("inside")).unwrap(), b"stays");
    assert_eq!(log.len(), 1);
    // Once it can be read, the next save has both.
    std::fs::remove_dir_all(dir.file()).unwrap();
    std::fs::write(dir.file(), old_form(&[record(1, 7, Status::Deleted)])).unwrap();
    close(log);
    assert_eq!(ids(&dir.file()), [1, 2]);
}

#[test]
fn a_cut_file_is_copied_and_its_whole_records_stay() {
    let dir = Scratch::new("cut");
    let mut bytes = old_form(&[1, 2, 3].map(|id| record(id, 7, Status::Deleted)));
    bytes.truncate(bytes.len() - 60);
    std::fs::write(dir.file(), &bytes).unwrap();
    let log = dir.open();
    wait_read(&log);
    assert_eq!(log.len(), 2);
    close(log);
    assert_eq!(dir.copies(), [bytes]);
    assert_eq!(ids(&dir.file()), [1, 2]);
    // The mended file is not copied again.
    let log = dir.open();
    log.add(&record(4, 7, Status::Deleted), 0, None);
    close(log);
    assert_eq!(dir.copies().len(), 1);
    assert_eq!(ids(&dir.file()), [1, 2, 4]);
}

#[test]
fn a_file_of_something_else_is_copied_before_it_is_replaced() {
    for (name, text) in [
        ("noise", "not json"),
        ("other", r#"{"settings": {"a": 1}}"#),
        ("rows", r#"{"messages": [{"text": "no record"}]}"#),
        ("text", r#"{"messages": "none"}"#),
    ] {
        let dir = Scratch::new(name);
        std::fs::write(dir.file(), text).unwrap();
        let log = dir.open();
        close(log);
        assert_eq!(dir.copies(), [text.as_bytes()], "{name}");
        assert!(ids(&dir.file()).is_empty(), "{name}");
    }
    // Nothing to keep of an empty file, and none is made of a log nobody added to.
    let dir = Scratch::new("empty");
    std::fs::write(dir.file(), "").unwrap();
    close(dir.open());
    assert!(dir.copies().is_empty());
    assert_eq!(std::fs::read(dir.file()).unwrap(), b"");
}

#[test]
fn changes_are_gathered_into_one_save_and_flushed_at_the_end() {
    let dir = Scratch::new("gather");
    let log = dir.open();
    wait_read(&log);
    for id in 1..=20 {
        log.add(&record(id, 7, Status::Deleted), 0, None);
    }
    assert!(!dir.file().exists());
    let state = log.0.lock();
    assert_eq!((state.changes, state.written), (20, 0));
    drop(state);
    flush_all();
    assert_eq!(ids(&dir.file()).len(), 20);
    // Without a flush the file follows on its own.
    log.remove(&[1]);
    let from = Instant::now();
    while ids(&dir.file()).len() != 19 {
        assert!(from.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(20));
    }
    close(log);
}

#[test]
fn a_log_opened_again_waits_for_the_last_save_of_the_one_before() {
    let dir = Scratch::new("again");
    let log = dir.open();
    log.add(&record(1, 7, Status::Deleted), 0, None);
    let held = Arc::downgrade(&log.0);
    let last = log.close();
    drop(log);
    let log = Log::open(Some(dir.file()), true, false, last);
    wait_read(&log);
    assert_eq!(log.len(), 1);
    // Nothing keeps the first one's memory.
    assert!(held.upgrade().is_none());
    close(log);
}

#[test]
fn a_log_that_may_not_write_leaves_the_file() {
    let dir = Scratch::new("readonly");
    let bytes = old_form(&[record(1, 7, Status::Deleted)]);
    std::fs::write(dir.file(), &bytes).unwrap();
    let log = Log::open(Some(dir.file()), false, false, None);
    wait_read(&log);
    log.add(&record(2, 7, Status::Deleted), 0, None);
    assert_eq!(log.len(), 2);
    close(log);
    assert_eq!(std::fs::read(dir.file()).unwrap(), bytes);
    // `clearLogsOnRestart` starts with none, in the file too.
    close(Log::open(Some(dir.file()), true, true, None));
    assert!(ids(&dir.file()).is_empty());
}

fn memory() -> Log {
    Log::open(None, false, false, None)
}

#[test]
fn the_limits_take_the_oldest() {
    let log = memory();
    for id in [5, 1, 4, 2] {
        log.add(&record(id, 7, Status::Deleted), 3, None);
    }
    assert!(!log.contains(1) && log.len() == 3);
    // At least twice the limit: the log was imported and stays.
    let mut many = Records::default();
    for id in 1..=9 {
        many.insert(id, Held::of(&record(id, 7, Status::Deleted)));
    }
    log.replace(many);
    log.add(&record(10, 7, Status::Deleted), 5, None);
    assert_eq!(log.len(), 10);
    log.remove(&[10]);
    log.add(&record(10, 7, Status::Deleted), 6, None);
    assert_eq!(log.list(Status::Deleted, false, 9, None).ids, [5, 6, 7, 8, 9, 10]);
    // By time: those up to minute 7 in the channels that are named.
    log.add(&record(6, 8, Status::Deleted), 0, None);
    let until = Held::of(&record(7, 7, Status::Deleted)).time;
    log.add(&record(11, 7, Status::Deleted), 0, Some((until, &|channel| channel == 7)));
    assert_eq!(log.list(Status::Deleted, false, 9, None).ids, [6, 8, 9, 10, 11]);
}

#[test]
fn records_are_found_by_channel_status_and_time() {
    let log = memory();
    for (id, channel, status) in [
        (1, 7, Status::Deleted),
        (2, 7, Status::Edited),
        (3, 7, Status::GhostPinged),
        (4, 8, Status::Deleted),
        (5, 7, Status::Deleted),
    ] {
        log.add(&record(id, channel, status), 0, None);
    }
    let of = |records: Vec<Record>| records.iter().map(|record| record.id).collect::<Vec<_>>();
    assert_eq!(of(log.deleted_between(7, 0, Id::MAX)), [1, 3, 5]);
    assert_eq!(of(log.deleted_between(7, 2, 3)), [3]);
    assert!(log.deleted_between(7, 3, 2).is_empty());
    assert_eq!(of(log.edited([1, 2, 9])), [2]);
    assert_eq!(log.channels(), HashSet::from([7, 8]));
    let found = log.list(Status::Deleted, true, 2, None);
    assert_eq!((found.ids.as_slice(), found.total), ([5, 4].as_slice(), 3));
    assert_eq!(found.records[1], record(4, 8, Status::Deleted));
    let found = log.list(Status::Deleted, false, 1, Some(&|message| message["channel_id"] == "7"));
    assert_eq!((found.ids.as_slice(), found.total, found.records.len()), ([1, 5].as_slice(), 2, 1));
}

#[test]
fn a_record_is_replaced_edited_and_removed() {
    let log = memory();
    log.add(&record(1, 7, Status::Edited), 0, None);
    log.add(&record(1, 8, Status::Deleted), 0, None);
    assert!(log.deleted_between(7, 0, Id::MAX).is_empty());
    assert_eq!(log.list(Status::Edited, true, 9, None).total, 0);
    let before = log.revision();
    log.edit(1, |_| false);
    log.edit(2, |_| true);
    assert_eq!(log.revision(), before);
    log.edit(1, |message| {
        message["path"] = json!("9.png");
        true
    });
    assert_eq!(log.get(1).unwrap().message["path"], "9.png");
    assert!(log.remove(&[1]) && !log.remove(&[1]));
    assert_eq!(log.size(), (0, 0));
}
