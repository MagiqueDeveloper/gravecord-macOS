use super::*;
use serde_json::json;

/// A folder of its own for one test, removed at its end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gravecord-people-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn file(&self) -> PathBuf {
        self.0.join(FILE)
    }

    fn open(&self, old_key: &'static str) -> Store {
        Store::open(Some(self.file()), true, old_key, None)
    }

    /// The names of the copies of a broken file.
    fn copies(&self) -> usize {
        let names = std::fs::read_dir(&self.0).unwrap().flatten().map(|file| file.file_name());
        names.filter(|name| name.to_string_lossy().contains(".broken-")).count()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn person(id: u64, name: &str, place: &str) -> Seen {
    Seen {
        id,
        username: name.to_owned(),
        tag: format!("{name} tag"),
        avatar: "a1".to_owned(),
        place: place.into(),
    }
}

fn batch(at_ms: i64, people: Vec<Seen>) -> Batch {
    Batch {
        at_ms,
        people,
        ..Batch::default()
    }
}

/// `count` invented people in the form of the old key, those with a lower id seen longer ago.
fn old_people(count: u64) -> Value {
    let users: serde_json::Map<String, Value> = (1..=count)
        .map(|id| {
            let user = json!({
                "id": id.to_string(), "username": format!("name{id}"), "tag": format!("Name {id}"),
                "avatar": format!("{id:032x}"), "extra": format!("Member in Server {}", id % 50), "updated_at_ms": id,
            });
            (id.to_string(), user)
        })
        .collect();
    json!({"users": users, "guilds": {"7": {
        "id": "7", "name": "Seven", "owner_id": "3", "owner_tag": "Name 3", "member_count": 2, "members": ["1", "3"],
    }}})
}

/// Lets the thread end and waits for it.
fn end(store: Store) {
    store.close().unwrap().join().unwrap();
}

fn on_disk(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn a_person_keeps_the_newest_names_and_stays_a_dm_partner() {
    let mut people = People::default();
    assert_eq!(people.see(batch(100, vec![person(10, "alice", DIRECT)])), Change::New);
    let mut later = person(10, "alice_new", "Member in Five");
    later.avatar.clear();
    assert_eq!(people.see(batch(200, vec![later])), Change::New);
    let saved = &people.users[&10];
    assert_eq!((&*saved.username, &*saved.avatar, &*saved.place), ("alice_new", "a1", DIRECT));
    assert_eq!(saved.seen_ms, 200);
    // The same again is nothing new, whatever the time and the place.
    let again = || person(10, "alice_new", "Member in Six");
    assert_eq!(people.see(batch(300, vec![again()])), Change::SeenAgain);
    assert_eq!(people.see(batch(300, vec![again()])), Change::None);
}

#[test]
fn a_server_lists_its_newest_members_and_keeps_those_before() {
    let mut people = People::default();
    let server = |members: Vec<u64>| SeenServer {
        id: 5,
        name: "Five".to_owned(),
        owner: Some(10),
        owner_tag: String::new(),
        members,
    };
    assert_eq!(people.see_server(server((1..=1500).collect())), Change::New);
    assert_eq!(people.servers[&5].members.len(), GUILD_MEMBER_LIMIT);
    assert_eq!(people.see_server(server(vec![2])), Change::None);
    assert_eq!(people.see_server(server(vec![9000, 2])), Change::New);
    let members = &people.servers[&5].members;
    assert_eq!((members.len(), &members[..3]), (GUILD_MEMBER_LIMIT, &[9000, 2, 1][..]));
}

/// Past the limit the members seen longest ago go. DM partners, friends, owners and those answered or mentioned
/// (`keep`) stay however old they are.
#[test]
fn only_plain_members_are_let_go() {
    let mut people = People::default();
    for id in 1..=10 {
        people.see(batch(id as i64, vec![person(id, "name", "Member in Five")]));
    }
    let mut keep = batch(0, Vec::new());
    keep.keep = HashSet::from([1, 4]);
    assert_eq!(people.see(keep), Change::New);
    assert!(!people.trim(8));
    assert!(people.trim(3));
    assert_eq!(people.users.keys().copied().collect::<Vec<_>>(), [1, 4, 8, 9, 10]);
}

#[test]
fn one_start_never_pushes_out_somebody_it_has_just_seen() {
    let mut people = People::default();
    people.see(batch(1, (1..=5000).map(|id| person(id, "old", "Member in Old")).collect()));
    let now = 100_000..100_000 + (MOST_SERVERS * SYNC_MEMBERS) as u64;
    people.see(batch(2, now.clone().map(|id| person(id, "new", "Member in New")).collect()));
    assert!(people.trim(MEMBER_LIMIT));
    assert_eq!(people.users.len(), MEMBER_LIMIT);
    assert!(now.clone().all(|id| people.users.contains_key(&id)));
}

#[test]
fn the_search_finds_names_ids_and_places_with_the_newest_first() {
    let mut people = People::default();
    people.see(batch(1, vec![person(11, "Zoe", "Member in Five")]));
    people.see(batch(3, vec![person(12, "cleo", "Member in Six"), person(13, "zoey", DIRECT)]));
    let ids = |query: &str, most: usize| -> Vec<u64> {
        people.search(query, most).iter().map(|found| found.id).collect()
    };
    // Seen at the same moment, they are in the order of their names.
    assert_eq!(ids("", 9), [12, 13, 11]);
    assert_eq!(ids("", 2), [12, 13]);
    assert_eq!(ids(" ZO ", 9), [13, 11]);
    assert_eq!(ids("member in", 9), [12, 11]);
    assert_eq!(ids("12", 9), [12]);
    assert!(ids("nobody", 9).is_empty());
}

/// The old key goes into the file, and leaves `storage.json` only once the file has it.
#[test]
fn the_old_key_is_taken_over_once() {
    const KEY: &str = "test-people-taken-over";
    let folder = Folder::new("takeover");
    crate::storage::set(KEY, old_people(4));
    let store = folder.open(KEY);
    store.reached().blocking_recv().unwrap();
    assert_eq!((store.counts().users, store.counts().servers), (4, 1));
    // The file is not written yet: the key is still what holds them.
    assert!(!folder.file().exists() && crate::storage::shared(KEY).is_some());
    end(store);
    assert!(crate::storage::shared(KEY).is_none());
    let saved = on_disk(&folder.file());
    assert_eq!(saved["users"]["2"]["username"], "name2");
    assert_eq!(saved["users"]["2"]["extra"], "Member in Server 2");
    assert_eq!(saved["guilds"]["7"]["members"], json!(["1", "3"]));
    // The owner of a listed server stays for good.
    assert_eq!(saved["users"]["3"]["kept"], true);
    assert!(saved["users"]["2"].get("kept").is_none());
}

/// With the plugin off the store is closed as soon as it is open: the old list still goes to the file, all of it.
#[test]
fn closed_at_once_it_still_takes_the_old_key_over() {
    const KEY: &str = "test-people-only-moved";
    let folder = Folder::new("moved");
    crate::storage::set(KEY, old_people(30));
    end(folder.open(KEY));
    assert!(crate::storage::shared(KEY).is_none());
    assert_eq!(on_disk(&folder.file())["users"].as_object().unwrap().len(), 30);
}

#[test]
fn the_old_key_stays_when_the_file_cannot_be_written() {
    const KEY: &str = "test-people-not-taken-over";
    let folder = Folder::new("full");
    // A folder in the way of the file.
    std::fs::create_dir_all(folder.file().join("in the way")).unwrap();
    crate::storage::set(KEY, old_people(4));
    let store = folder.open(KEY);
    store.reached().blocking_recv().unwrap();
    assert_eq!(store.counts().users, 4);
    end(store);
    assert!(crate::storage::shared(KEY).is_some());
    crate::storage::remove(KEY);
}

#[test]
fn of_the_file_and_the_old_key_the_newest_wins() {
    const KEY: &str = "test-people-newest";
    let folder = Folder::new("newest");
    let store = folder.open(KEY);
    let seen = |at, id, name| store.see(batch(at, vec![person(id, name, "Member in Nine")]));
    seen(1, 2, "older");
    seen(9, 3, "newer");
    end(store);
    crate::storage::set(KEY, old_people(4));
    let store = folder.open(KEY);
    end(store);
    let saved = on_disk(&folder.file());
    assert_eq!(saved["users"]["2"]["username"], "name2");
    assert_eq!(saved["users"]["3"]["username"], "newer");
    assert_eq!(saved["users"].as_object().unwrap().len(), 4);
}

/// A cut file is copied first and its whole entries stay.
#[test]
fn a_broken_file_is_kept_as_a_copy() {
    let folder = Folder::new("broken");
    let text = serde_json::to_string(&old_people(6)).unwrap();
    let cut = &text[..text.find("\"5\"").unwrap() + 20];
    std::fs::write(folder.file(), cut).unwrap();
    let store = folder.open("test-people-broken");
    store.reached().blocking_recv().unwrap();
    assert_eq!(store.counts().users, 4);
    assert_eq!(folder.copies(), 1);
    end(store);
    assert_eq!(on_disk(&folder.file())["users"].as_object().unwrap().len(), 4);
    let copy = std::fs::read_dir(&folder.0).unwrap().flatten().find(|file| file.path() != folder.file());
    assert_eq!(std::fs::read_to_string(copy.unwrap().path()).unwrap(), cut);
}

/// That somebody was seen again is written once a day; a new name at once.
#[test]
fn seen_again_alone_is_not_written_the_same_day() {
    let folder = Folder::new("daily");
    let now = chrono::Utc::now().timestamp_millis();
    let store = folder.open("test-people-daily");
    store.see(batch(now, vec![person(1, "ada", "Member in Five")]));
    end(store);
    let first = std::fs::read(folder.file()).unwrap();
    let see = |at_ms: i64, name: &str| {
        let store = folder.open("test-people-daily");
        store.see(batch(at_ms, vec![person(1, name, "Member in Six")]));
        end(store);
        std::fs::read(folder.file()).unwrap()
    };
    assert_eq!(see(now + 60_000, "ada"), first);
    let next_day = see(now + DAY_MS + 60_000, "ada");
    assert_ne!(next_day, first);
    assert_ne!(see(now + DAY_MS + 120_000, "bea"), next_day);
}

/// A run of batches makes one save, about a second after the first; the flush at the end does not wait for it.
#[test]
fn changes_are_gathered_and_flushed_at_the_end() {
    let folder = Folder::new("gather");
    let store = folder.open("test-people-gather");
    for id in 1..=50 {
        store.see(batch(id as i64, vec![person(id, "name", "Member in Five")]));
    }
    store.reached().blocking_recv().unwrap();
    assert!(!folder.file().exists());
    flush_all();
    assert_eq!(on_disk(&folder.file())["users"].as_object().unwrap().len(), 50);
    end(store);
}

#[test]
fn cleared_nobody_is_left_in_the_file() {
    let folder = Folder::new("clear");
    std::fs::write(folder.file(), old_people(6).to_string()).unwrap();
    let store = folder.open("test-people-clear");
    store.clear();
    let text = store.text().blocking_recv().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!({"users": {}, "guilds": {}}));
    end(store);
    assert_eq!(on_disk(&folder.file())["users"], json!({}));
}

/// The first time the limit applies the list with everyone in it is kept beside the file, until it is cleared.
#[test]
fn the_whole_list_is_kept_once_before_anyone_goes() {
    let folder = Folder::new("whole");
    let whole = folder.0.join(WHOLE_FILE);
    let count = MEMBER_LIMIT as u64 + 5;
    let old: Value = old_people(count);
    std::fs::write(folder.file(), serde_json::to_vec(&old).unwrap()).unwrap();
    let store = folder.open("test-people-whole");
    store.see(batch(count as i64 + 1, vec![person(1, "name1", "Seven")]));
    store.reached().blocking_recv().unwrap();
    // The session has not named the people who stay.
    assert!(!whole.exists());
    let session = |at_ms| Batch {
        at_ms,
        whole: true,
        ..Batch::default()
    };
    store.see(session(count as i64 + 2));
    store.reached().blocking_recv().unwrap();
    // The owner of the server stays beside the limit.
    assert_eq!(store.counts().users, MEMBER_LIMIT + 1);
    assert_eq!(on_disk(&whole)["users"].as_object().unwrap().len(), MEMBER_LIMIT + 5);
    // Somebody new pushes the next one out; the first copy stays.
    let mut more = session(count as i64 + 3);
    more.people.push(person(count + 1, "new", "Seven"));
    store.see(more);
    store.reached().blocking_recv().unwrap();
    assert_eq!(store.counts().users, MEMBER_LIMIT + 1);
    assert!(on_disk(&whole)["users"].get((count + 1).to_string()).is_none());
    store.clear();
    store.reached().blocking_recv().unwrap();
    assert!(!whole.exists());
    end(store);
}

/// A run that may not write leaves the file and the old key.
#[test]
fn a_run_that_may_not_write_leaves_everything() {
    const KEY: &str = "test-people-read-only";
    let folder = Folder::new("read-only");
    crate::storage::set(KEY, old_people(3));
    let store = Store::open(Some(folder.file()), false, KEY, None);
    store.see(batch(1, vec![person(90, "new", "Member in Five")]));
    store.reached().blocking_recv().unwrap();
    assert_eq!(store.counts().users, 4);
    end(store);
    assert!(!folder.file().exists() && crate::storage::shared(KEY).is_some());
    crate::storage::remove(KEY);
}

/// With 200,000 people nothing the interface calls takes longer than a few ms, whatever the thread is doing, and the
/// first whole batch brings them down to the limit.
#[test]
fn a_very_long_list_never_holds_the_caller_up() {
    let folder = Folder::new("large");
    std::fs::write(folder.file(), old_people(200_000).to_string()).unwrap();
    let mut longest = Duration::ZERO;
    let mut timed = |call: &mut dyn FnMut()| {
        let began = Instant::now();
        call();
        longest = longest.max(began.elapsed());
    };
    let mut store = None;
    timed(&mut || store = Some(folder.open("test-people-large")));
    let store = store.unwrap();
    let mut found = None;
    let mut text = None;
    timed(&mut || found = Some(store.search("name19".to_owned(), 40)));
    timed(&mut || text = Some(store.text()));
    timed(&mut || {
        store.counts();
    });
    let found = found.unwrap().blocking_recv().unwrap();
    assert_eq!((found.rows.len(), found.rows[0].id), (40, 199_999));
    assert!(text.unwrap().blocking_recv().unwrap().contains("name200000"));
    assert_eq!(store.counts().users, 200_000);
    let mut sync = batch(1_000_000, vec![person(5, "partner", DIRECT)]);
    sync.whole = true;
    sync.keep = HashSet::from([5, 6]);
    let mut sync = Some(sync);
    timed(&mut || store.see(sync.take().unwrap()));
    store.reached().blocking_recv().unwrap();
    // The two that are kept, the owner of the server, and the members seen last.
    assert_eq!(store.counts().users, MEMBER_LIMIT + 3);
    assert!(longest < Duration::from_millis(500), "{longest:?}");
    end(store);
}
