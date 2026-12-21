//! The client's local key-value storage: what the official client keeps in `localStorage` through its `Storage`
//! wrapper (`y.w` in module 889558, e.g. `MaskedLinkStore`). One JSON object at `%LOCALAPPDATA%\gravecord\storage.json`,
//! read once and written through on every change. Never holds tokens.
//!
//! Capture runs (`--capture`, or a build with the `capture` feature: the parity harness) keep theirs at
//! `%LOCALAPPDATA%\gravecord-capture\storage.json`, so tests never read or change the user's settings, and they
//! do not write it either unless the run sets `GRAVECORD_STORAGE_WRITE=1`.

use serde_json::{Map, Value};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const WRITE_DEBOUNCE: Duration = Duration::from_millis(150);
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
const IO_RETRY_DELAYS: [Duration; 5] = [
    Duration::from_millis(15),
    Duration::from_millis(30),
    Duration::from_millis(60),
    Duration::from_millis(120),
    Duration::from_millis(250),
];
/// Set when an existing `storage.json` could not be read at startup due to an I/O error, so
/// in-session writes never overwrite an intact file on disk with an empty map.
static LOAD_FAILED: AtomicBool = AtomicBool::new(false);

/// The folder under `%LOCALAPPDATA%` that holds the storage file: `gravecord-<profile>` for a profile that
/// `GRAVECORD_PROFILE` names (`dc_auth::credentials::profile`), which also keeps its own login entry.
fn folder(capture: bool, profile: Option<&str>) -> String {
    if capture {
        "gravecord-capture".to_owned()
    } else {
        dc_auth::credentials::service_for(profile)
    }
}

fn file_in(local_app_data: &Path, capture: bool) -> PathBuf {
    local_app_data
        .join(folder(capture, dc_auth::credentials::profile()))
        .join("storage.json")
}

/// This run keeps a separate profile (`GRAVECORD_PROFILE`): it leaves what belongs to the install alone, such as
/// the Open on Startup entry.
pub fn is_profile_run() -> bool {
    dc_auth::credentials::profile().is_some()
}

/// This run is a harness run: the `capture` feature, or `--capture <png>` on the command line.
pub fn is_capture_run() -> bool {
    cfg!(feature = "capture") || std::env::args().any(|arg| arg == "--capture")
}

/// Harness runs set `GRAVECORD_NO_SETTINGS_WRITE` so a scripted click never changes the account's settings. The
/// switch only exists in a capture build; a shipped build ignores the variable and always writes.
pub fn settings_writes_blocked() -> bool {
    cfg!(feature = "capture") && std::env::var_os("GRAVECORD_NO_SETTINGS_WRITE").is_some()
}

/// The per-user folder the data folder sits in. Windows uses `%LOCALAPPDATA%`, macOS uses
/// `~/Library/Application Support`, and other platforms use `$XDG_CONFIG_HOME` or `~/.config`.
pub fn local_app_data() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    }
    #[cfg(target_os = "macos")]
    {
        home_dir().map(|home| home.join("Library/Application Support"))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| home_dir().map(|home| home.join(".config")))
    }
}

/// The user's home folder: `%USERPROFILE%` on Windows, `$HOME` elsewhere.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
    }
}

/// `%LOCALAPPDATA%\gravecord` (or `gravecord-capture`): where this run keeps its files. A test keeps its files in a
/// folder of its own under the system temp folder, so it never reads the install's caches or rotates its logs.
pub fn data_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join("gravecord-test"));
    }
    local_app_data().map(|dir| dir.join(folder(is_capture_run(), dc_auth::credentials::profile())))
}

/// Where the start cache and the picture cache live: the data folder, or in a capture build the folder
/// `GRAVECORD_CACHE_DIR` names, so a harness run that measures warm starts keeps its caches apart from other runs.
pub fn cache_dir() -> Option<PathBuf> {
    if cfg!(feature = "capture")
        && let Some(dir) = std::env::var_os("GRAVECORD_CACHE_DIR")
    {
        return Some(PathBuf::from(dir));
    }
    data_dir()
}

fn path() -> Option<PathBuf> {
    local_app_data().map(|dir| file_in(&dir, is_capture_run()))
}

fn is_transient_io_error(error: &std::io::Error) -> bool {
    if matches!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::Interrupted
    ) {
        return true;
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(5 | 32)) {
        return true;
    }
    false
}

fn retry_io<T>(
    delays: &[Duration],
    mut op: impl FnMut() -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut attempt = 0;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(error) if attempt < delays.len() && is_transient_io_error(&error) => {
                std::thread::sleep(delays[attempt]);
                attempt += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

#[derive(Debug, PartialEq)]
struct LoadOutcome {
    map: Map<String, Value>,
    protect_existing: bool,
}

fn load_snapshot(path: &Path, delays: &[Duration]) -> LoadOutcome {
    match retry_io(delays, || std::fs::read(path)) {
        Ok(bytes) => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(map)) => LoadOutcome {
                map,
                protect_existing: false,
            },
            Ok(_) => {
                tracing::warn!(
                    path = %path.display(),
                    "storage.json root is not a JSON object; starting with empty storage"
                );
                LoadOutcome {
                    map: Map::new(),
                    protect_existing: false,
                }
            }
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "storage.json could not be parsed; starting with empty storage"
                );
                LoadOutcome {
                    map: Map::new(),
                    protect_existing: false,
                }
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => LoadOutcome {
            map: Map::new(),
            protect_existing: false,
        },
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                %error,
                "storage.json could not be read; keeping existing file untouched for this session"
            );
            LoadOutcome {
                map: Map::new(),
                protect_existing: true,
            }
        }
    }
}

fn cell() -> &'static Mutex<Map<String, Value>> {
    static CELL: OnceLock<Mutex<Map<String, Value>>> = OnceLock::new();
    CELL.get_or_init(|| {
        if cfg!(test) {
            return Mutex::new(Map::new());
        }
        let outcome = path().map_or_else(
            || LoadOutcome {
                map: Map::new(),
                protect_existing: false,
            },
            |path| load_snapshot(&path, &IO_RETRY_DELAYS),
        );
        if outcome.protect_existing {
            LOAD_FAILED.store(true, Ordering::Release);
        }
        Mutex::new(outcome.map)
    })
}

pub fn get(key: &str) -> Option<Value> {
    cell().lock().ok()?.get(key).cloned()
}

/// Counts the changes of the map; each key keeps the count of its last change.
static CHANGES: AtomicU64 = AtomicU64::new(0);

fn changed_at() -> &'static Mutex<std::collections::HashMap<String, u64>> {
    static CHANGED_AT: OnceLock<Mutex<std::collections::HashMap<String, u64>>> = OnceLock::new();
    CHANGED_AT.get_or_init(Mutex::default)
}

/// Notes a change of `key` (called with the map held, so a reader never sees the value before the count).
fn note_change(key: &str) {
    let count = CHANGES.fetch_add(1, Ordering::AcqRel) + 1;
    if let Ok(mut changed) = changed_at().lock() {
        match changed.get_mut(key) {
            Some(at) => *at = count,
            None => {
                changed.insert(key.to_owned(), count);
            }
        }
    }
}

/// When `key` last changed (`set` of a new value, `remove` of a held value), 0 for never: a reader keeps what it
/// parsed from the key until this moves on.
pub fn generation(key: &str) -> u64 {
    changed_at()
        .lock()
        .ok()
        .and_then(|changed| changed.get(key).copied())
        .unwrap_or(0)
}

/// `f` on a key's value (`Null` when it holds none) without copying it.
pub fn read<R>(key: &str, f: impl FnOnce(&Value) -> R) -> R {
    let map = cell().lock().ok();
    f(map
        .as_ref()
        .and_then(|map| map.get(key))
        .unwrap_or(&Value::Null))
}

#[derive(Default)]
struct WriterState {
    dirty_gen: u64,
    flushed_gen: u64,
    deadline: Option<Instant>,
    force_flush: bool,
}

struct WriterSync {
    state: Mutex<WriterState>,
    cv: Condvar,
}

static WRITER: OnceLock<WriterSync> = OnceLock::new();

fn writer_sync() -> &'static WriterSync {
    WRITER.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("storage-writer".to_owned())
            .spawn(writer_loop);
        WriterSync {
            state: Mutex::new(WriterState::default()),
            cv: Condvar::new(),
        }
    })
}

fn write_snapshot(path: &Path, map: &Map<String, Value>) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(bytes) = serde_json::to_vec_pretty(map) else {
        return;
    };
    // Write beside, flush to disk, and rename so a crash or power loss never leaves half a file.
    let temporary = path.with_extension("json.tmp");
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        tracing::warn!(path = %path.display(), %error, "failed to write storage.json.tmp");
        return;
    }
    if let Err(error) = retry_io(&IO_RETRY_DELAYS, || std::fs::rename(&temporary, path)) {
        let _ = std::fs::remove_file(&temporary);
        tracing::warn!(path = %path.display(), %error, "failed to replace storage.json");
    }
}

fn writer_loop() {
    let sync = writer_sync();
    loop {
        let target_gen = {
            let Ok(mut state) = sync.state.lock() else {
                return;
            };
            while state.dirty_gen == state.flushed_gen {
                state = match sync.cv.wait(state) {
                    Ok(guard) => guard,
                    Err(_) => return,
                };
            }
            loop {
                if state.force_flush {
                    break;
                }
                let Some(deadline) = state.deadline else {
                    break;
                };
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                state = match sync.cv.wait_timeout(state, deadline.saturating_duration_since(now)) {
                    Ok((guard, _)) => guard,
                    Err(_) => return,
                };
            }
            state.force_flush = false;
            state.dirty_gen
        };
        if let Some(path) = path()
            && let Ok(map) = cell().lock().map(|guard| guard.clone())
        {
            write_snapshot(&path, &map);
        }
        if let Ok(mut state) = sync.state.lock() {
            if target_gen > state.flushed_gen {
                state.flushed_gen = target_gen;
            }
            sync.cv.notify_all();
        }
    }
}

pub fn set(key: &str, value: Value) {
    let Ok(mut map) = cell().lock() else {
        return;
    };
    if map.get(key) == Some(&value) {
        return;
    }
    map.insert(key.to_owned(), value);
    note_change(key);
    drop(map);
    schedule_write();
}

/// `Storage.remove`: forgets a key, and schedules a coalesced write-through.
pub fn remove(key: &str) {
    let Ok(mut map) = cell().lock() else {
        return;
    };
    if map.remove(key).is_some() {
        note_change(key);
        drop(map);
        schedule_write();
    }
}

/// A harness run reads its file and keeps its changes in memory only, so every run starts from the same state and
/// a control clicked in one run (a volume slider, a theme) cannot change the next. A run that tests a restart says
/// `GRAVECORD_STORAGE_WRITE=1`.
fn writes_through(capture: bool, asked: bool) -> bool {
    !capture || asked
}

fn schedule_write() {
    if cfg!(test) || LOAD_FAILED.load(Ordering::Acquire) {
        return;
    }
    let asked = std::env::var("GRAVECORD_STORAGE_WRITE").as_deref() == Ok("1");
    if !writes_through(is_capture_run(), asked) {
        return;
    }
    let sync = writer_sync();
    if let Ok(mut state) = sync.state.lock() {
        state.dirty_gen = state.dirty_gen.saturating_add(1);
        state.deadline = Some(Instant::now() + WRITE_DEBOUNCE);
        sync.cv.notify_all();
    }
}

/// Flushes any pending debounced `storage.json` write synchronously before exit.
pub fn flush() {
    if cfg!(test) || LOAD_FAILED.load(Ordering::Acquire) {
        return;
    }
    let asked = std::env::var("GRAVECORD_STORAGE_WRITE").as_deref() == Ok("1");
    if !writes_through(is_capture_run(), asked) {
        return;
    }
    let Some(sync) = WRITER.get() else {
        return;
    };
    let Ok(mut state) = sync.state.lock() else {
        return;
    };
    if state.dirty_gen == state.flushed_gen {
        return;
    }
    let target = state.dirty_gen;
    state.force_flush = true;
    sync.cv.notify_all();
    let deadline = Instant::now() + FLUSH_TIMEOUT;
    while state.flushed_gen < target {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        state = match sync.cv.wait_timeout(state, deadline.saturating_duration_since(now)) {
            Ok((guard, _)) => guard,
            Err(_) => break,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change of a key moves its generation on, an unchanged write or another key's change does not; `read` sees
    /// the value without a copy, and `Null` for a key never set.
    #[test]
    fn a_change_moves_the_generation_and_read_sees_it() {
        let key = "test-generation-read";
        assert_eq!(generation(key), 0);
        assert!(read(key, Value::is_null));
        set(key, Value::from(1));
        let after_set = generation(key);
        assert!(after_set > 0);
        assert_eq!(read(key, |value| value.as_i64()), Some(1));
        set(key, Value::from(1));
        set("test-generation-other", Value::from(2));
        assert_eq!(generation(key), after_set);
        remove(key);
        assert!(generation(key) > after_set);
        assert!(read(key, Value::is_null));
    }

    /// A test run keeps its files out of the install's folder: voice logs, sound files and caches go to the temp folder.
    #[test]
    fn a_test_run_keeps_its_files_out_of_the_install_folder() {
        let dir = data_dir().expect("a data folder");
        assert!(dir.starts_with(std::env::temp_dir()), "{}", dir.display());
        if let Some(install) = local_app_data() {
            assert!(!dir.starts_with(install.join("gravecord")), "{}", dir.display());
        }
    }

    #[test]
    fn a_harness_run_keeps_its_changes_in_memory_unless_it_asks() {
        assert!(writes_through(false, false));
        assert!(!writes_through(true, false));
        assert!(writes_through(true, true));
    }

    #[test]
    fn capture_runs_never_share_the_owners_file() {
        let local = Path::new("C:\\Users\\someone\\AppData\\Local");
        let owner = file_in(local, false);
        let harness = file_in(local, true);
        assert_eq!(owner, local.join("gravecord").join("storage.json"));
        assert_eq!(
            harness,
            local.join("gravecord-capture").join("storage.json")
        );
        assert_ne!(owner, harness);
        assert!(
            !harness.starts_with(owner.parent().unwrap()),
            "the capture folder is not inside the user's"
        );
    }

    #[test]
    fn the_capture_feature_selects_the_capture_file() {
        // With the feature on, every process of that build is a harness run, whatever its arguments.
        if cfg!(feature = "capture") {
            assert!(is_capture_run());
            let path = path().expect("LOCALAPPDATA is set");
            assert!(path.to_string_lossy().contains("gravecord-capture"));
        } else {
            assert!(
                path().is_none_or(|path| !path.to_string_lossy().contains("gravecord-capture"))
                    || std::env::args().any(|arg| arg == "--capture")
            );
        }
    }

    #[test]
    fn write_snapshot_roundtrips_json_and_identical_map_insert_is_noop() {
        let mut map = Map::new();
        map.insert("theme".to_owned(), Value::String("dark".to_owned()));
        let same = Value::String("dark".to_owned());
        assert_eq!(map.get("theme"), Some(&same));

        let dir = std::env::temp_dir().join(format!("gravecord-storage-test-{}", std::process::id()));
        let target = dir.join("storage.json");
        write_snapshot(&target, &map);
        let read: Value = serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
        assert_eq!(read["theme"], "dark");
        assert!(!target.with_extension("json.tmp").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retry_io_recovers_from_transient_errors_and_stops_on_permanent() {
        let mut attempts = 0usize;
        let value = retry_io(&[Duration::ZERO, Duration::ZERO], || {
            attempts += 1;
            if attempts < 3 {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "locked",
                ))
            } else {
                Ok(42)
            }
        })
        .unwrap();
        assert_eq!(value, 42);
        assert_eq!(attempts, 3);

        let mut not_found_attempts = 0usize;
        let err = retry_io(&[Duration::ZERO, Duration::ZERO], || {
            not_found_attempts += 1;
            Err::<(), _>(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "missing",
            ))
        })
        .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(not_found_attempts, 1);
    }

    #[test]
    fn load_snapshot_protects_existing_path_on_io_error_but_not_on_missing_file() {
        let dir =
            std::env::temp_dir().join(format!("gravecord-storage-load-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let missing = dir.join("missing.json");
        let missing_outcome = load_snapshot(&missing, &[]);
        assert!(missing_outcome.map.is_empty());
        assert!(!missing_outcome.protect_existing);

        // Passing a directory path forces a non-NotFound I/O error on read.
        let io_error_outcome = load_snapshot(&dir, &[]);
        assert!(io_error_outcome.map.is_empty());
        assert!(io_error_outcome.protect_existing);

        let target = dir.join("storage.json");
        let mut map = Map::new();
        map.insert(
            "audio.push_to_talk_shortcut".to_owned(),
            serde_json::json!([[0, 20, 1]]),
        );
        write_snapshot(&target, &map);
        let loaded = load_snapshot(&target, &[]);
        assert!(!loaded.protect_existing);
        assert_eq!(
            loaded.map.get("audio.push_to_talk_shortcut"),
            Some(&serde_json::json!([[0, 20, 1]]))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
