//! PasscodeLock: a 6 digit PIN in front of the window. This half holds what does not draw: the kept PIN record, the
//! wait after wrong tries, whether the app is locked now, and the guard that keeps the plugin on until the PIN was
//! typed (`plugins::update`). The screen, the dialogs and the button are in `ui/plugin_hooks/passcode_lock.rs`.
//!
//! The lock hides the app from someone at the PC. It encrypts nothing: whoever can read or change this Windows
//! account's files can get past it.

use super::State;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rand::RngCore;
use serde_json::{Value, json};
use std::cell::Cell;
use zeroize::Zeroizing;

pub(crate) const ID: &str = "PasscodeLock";
/// The PIN's length.
pub(crate) const DIGITS: usize = 6;
/// The `storage.json` key of the record. It is not part of the plugins' own state, so an exported backup holds
/// neither the hash nor the count of wrong tries.
#[cfg(not(test))]
const STORAGE_KEY: &str = "passcode-lock";

/// scrypt's cost: 2^15 rounds of 8 blocks take 32 MB and around a tenth of a second for each try. Tests use the
/// smallest cost.
const LOG_N: u8 = if cfg!(test) { 1 } else { 15 };
const BLOCKS: u32 = 8;
const LANES: u32 = 1;
/// The highest cost read back from the file, so a damaged record cannot ask for gigabytes.
const LOG_N_MAX: u64 = 20;

/// Wrong tries before the first wait.
const FREE_TRIES: u32 = 5;
/// How long the next try waits after the fifth wrong one, the sixth, and so on; the last one repeats.
const WAITS_MS: [u64; 5] = [30_000, 60_000, 300_000, 900_000, 1_800_000];

/// The kept PIN: its salted scrypt hash and the wrong tries since it was last typed right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    log_n: u8,
    salt: [u8; 16],
    hash: [u8; 32],
    failures: u32,
    /// Unix milliseconds before which no try counts.
    retry_at: u64,
    /// The app was locked when this was kept: ending it and starting it again does not open it.
    pub locked: bool,
}

/// Exactly six ASCII digits.
pub(crate) fn valid_pin(pin: &str) -> bool {
    pin.len() == DIGITS && pin.bytes().all(|byte| byte.is_ascii_digit())
}

fn derive(pin: &str, salt: &[u8], log_n: u8) -> Option<Zeroizing<[u8; 32]>> {
    let params = scrypt::Params::new(log_n, BLOCKS, LANES, 32).ok()?;
    let mut out = Zeroizing::new([0; 32]);
    scrypt::scrypt(pin.as_bytes(), salt, &params, out.as_mut()).ok()?;
    Some(out)
}

/// Compares every byte whatever the first difference is.
fn same(left: &[u8; 32], right: &[u8; 32]) -> bool {
    left.iter()
        .zip(right)
        .fold(0, |difference, (a, b)| difference | (a ^ b))
        == 0
}

/// How long the next try waits after `failures` wrong ones in a row.
pub(crate) fn wait_after(failures: u32) -> u64 {
    let Some(step) = failures.checked_sub(FREE_TRIES) else {
        return 0;
    };
    WAITS_MS[(step as usize).min(WAITS_MS.len() - 1)]
}

impl Record {
    /// A record of a new PIN with a salt of its own. Slow: call it off the UI thread.
    pub(crate) fn new(pin: &str) -> Option<Self> {
        if !valid_pin(pin) {
            return None;
        }
        let mut salt = [0; 16];
        rand::rng().fill_bytes(&mut salt);
        Some(Self {
            log_n: LOG_N,
            salt,
            hash: *derive(pin, &salt, LOG_N)?,
            failures: 0,
            retry_at: 0,
            locked: false,
        })
    }

    /// Whether `pin` is the kept one. Slow: call it off the UI thread.
    pub(crate) fn matches(&self, pin: &str) -> bool {
        valid_pin(pin)
            && derive(pin, &self.salt, self.log_n).is_some_and(|hash| same(&hash, &self.hash))
    }

    /// Milliseconds until the next try counts. Never longer than the wait itself, so a clock set back does not
    /// lock the user out for longer.
    pub(crate) fn wait_ms(&self, now: u64) -> u64 {
        self.retry_at
            .saturating_sub(now)
            .min(wait_after(self.failures))
    }

    fn failed(&mut self, now: u64) {
        self.failures = self.failures.saturating_add(1);
        self.retry_at = now.saturating_add(wait_after(self.failures));
    }

    fn passed(&mut self) {
        self.failures = 0;
        self.retry_at = 0;
    }

    fn to_value(&self) -> Value {
        json!({
            "kdf": "scrypt",
            "logN": self.log_n,
            "salt": STANDARD.encode(self.salt),
            "hash": STANDARD.encode(self.hash),
            "failures": self.failures,
            "retryAt": self.retry_at,
            "locked": self.locked,
        })
    }

    fn from_value(value: &Value) -> Option<Self> {
        let bytes = |key: &str| STANDARD.decode(value[key].as_str()?).ok();
        if value["kdf"] != "scrypt" {
            return None;
        }
        Some(Self {
            log_n: value["logN"]
                .as_u64()
                .filter(|log_n| (1..=LOG_N_MAX).contains(log_n))? as u8,
            salt: bytes("salt")?.try_into().ok()?,
            hash: bytes("hash")?.try_into().ok()?,
            failures: value["failures"].as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32,
            retry_at: value["retryAt"].as_u64().unwrap_or(0),
            locked: value["locked"].as_bool().unwrap_or(false),
        })
    }
}

/// The kept PIN, if one is set.
#[cfg(not(test))]
pub(crate) fn record() -> Option<Record> {
    crate::storage::read(STORAGE_KEY, Record::from_value)
}

#[cfg(not(test))]
fn store(value: Option<Value>) {
    match value {
        Some(value) => crate::storage::set(STORAGE_KEY, value),
        None => crate::storage::remove(STORAGE_KEY),
    }
    crate::storage::flush();
}

/// Each test thread has a record of its own: one test's PIN must not guard the plugins of another.
#[cfg(test)]
pub(crate) fn record() -> Option<Record> {
    TEST_STORE.with_borrow(Record::from_value)
}

#[cfg(test)]
fn store(value: Option<Value>) {
    TEST_STORE.set(value.unwrap_or_default());
}

#[cfg(test)]
thread_local! {
    static TEST_STORE: std::cell::RefCell<Value> = const { std::cell::RefCell::new(Value::Null) };
}

pub(crate) fn has_pin() -> bool {
    record().is_some()
}

/// Keeps `record` on disk before returning: closing the app right after a wrong try does not take the try back.
pub(crate) fn keep(record: &Record) {
    store(Some(record.to_value()));
}

pub(crate) fn forget_pin() {
    store(None);
}

/// Counts the outcome of a try at the kept PIN.
pub(crate) fn tried(right: bool, now: u64) {
    let Some(mut record) = record() else {
        return;
    };
    let before = record.clone();
    if right {
        record.passed();
    } else {
        record.failed(now);
    }
    if record != before {
        keep(&record);
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// What a change of the plugins' state wanted to turn off before the PIN was typed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TurnOff {
    /// The master switch of every plugin.
    pub master: bool,
    /// The plugin's own switch.
    pub plugin: bool,
}

thread_local! {
    /// The app is locked. Kept on the UI thread, where everything that asks runs.
    static LOCKED: Cell<bool> = const { Cell::new(false) };
    /// The PIN was typed for the change being made now.
    static ALLOWED: Cell<bool> = const { Cell::new(false) };
    static ASKED: Cell<Option<TurnOff>> = const { Cell::new(None) };
}

/// The app is locked: nothing of the account may be drawn, opened or announced.
pub(crate) fn locked() -> bool {
    LOCKED.get()
}

pub(crate) fn set_locked(locked: bool) {
    LOCKED.set(locked);
    if let Some(mut record) = record().filter(|record| record.locked != locked) {
        record.locked = locked;
        keep(&record);
    }
}

/// Whether a change of `state` has to leave the plugin on.
pub(super) fn guards(state: &State) -> bool {
    state.master && state.enabled(ID) && !ALLOWED.get() && has_pin()
}

/// Puts the plugin's switches back on after a change that turned them off, and notes the change for the PIN dialog.
pub(super) fn keep_on(state: &mut State) {
    let wanted = TurnOff {
        master: !state.master,
        plugin: !state.enabled(ID),
    };
    if wanted == TurnOff::default() {
        return;
    }
    state.master = true;
    state.set_enabled(ID, true);
    ASKED.set(Some(wanted));
}

/// The change that waits for the PIN, once.
pub(crate) fn take_asked() -> Option<TurnOff> {
    ASKED.take()
}

/// The PIN was typed: what was asked for is turned off. Without the plugin the PIN goes too; under the master switch
/// alone it stays for when the plugins come back.
pub(crate) fn turn_off(what: TurnOff) {
    ALLOWED.set(true);
    super::update(|state| {
        if what.plugin {
            state.set_enabled(ID, false);
        }
        if what.master {
            state.master = false;
        }
    });
    ALLOWED.set(false);
    if what.plugin {
        forget_pin();
    }
}

/// Held by every test that turns the plugin on: the test threads share the plugins' state.
#[cfg(test)]
pub(crate) fn test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_is_six_digits() {
        assert!(valid_pin("012345"));
        for pin in ["", "12345", "1234567", "12345a", "12 456", "١٢٣٤٥٦"] {
            assert!(!valid_pin(pin), "{pin}");
            assert!(Record::new(pin).is_none(), "{pin}");
        }
    }

    #[test]
    fn the_record_knows_its_pin_and_never_holds_it() {
        let record = Record::new("482915").unwrap();
        assert!(record.matches("482915"));
        assert!(!record.matches("482916"));
        assert!(!record.matches("48291"));
        let stored = record.to_value();
        assert!(!stored.to_string().contains("482915"));
        let read = Record::from_value(&stored).unwrap();
        assert_eq!(read, record);
        assert!(read.matches("482915"));
        // A salt of its own: the same PIN set twice leaves two different records.
        let again = Record::new("482915").unwrap();
        assert_ne!((again.salt, again.hash), (record.salt, record.hash));
    }

    #[test]
    fn a_damaged_record_is_no_record() {
        let good = Record::new("482915").unwrap().to_value();
        for (key, value) in [
            ("kdf", json!("md5")),
            ("logN", json!(0)),
            ("logN", json!(60)),
            ("salt", json!("AAAA")),
            ("hash", json!("not base64!")),
            ("hash", Value::Null),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert_eq!(Record::from_value(&bad), None, "{key}");
        }
        assert_eq!(Record::from_value(&Value::Null), None);
    }

    #[test]
    fn wrong_tries_wait_longer_and_a_right_one_starts_over() {
        assert_eq!((0..5).map(wait_after).sum::<u64>(), 0);
        assert_eq!(
            (5..12).map(|n| wait_after(n) / 1000).collect::<Vec<_>>(),
            [30, 60, 300, 900, 1800, 1800, 1800]
        );
        let mut record = Record::new("482915").unwrap();
        for _ in 0..4 {
            record.failed(1_000);
            assert_eq!(record.wait_ms(1_000), 0);
        }
        record.failed(1_000);
        assert_eq!(record.wait_ms(1_000), 30_000);
        assert_eq!(record.wait_ms(21_000), 10_000);
        assert_eq!(record.wait_ms(31_000), 0);
        // The count is part of the record, so a restart does not reset it.
        let read = Record::from_value(&record.to_value()).unwrap();
        assert_eq!(read.wait_ms(1_000), 30_000);
        // A clock set back an hour does not add an hour.
        record.retry_at += 3_600_000;
        assert_eq!(record.wait_ms(1_000), 30_000);
        record.passed();
        assert_eq!(record.wait_ms(1_000), 0);
        record.failed(1_000);
        assert_eq!(record.wait_ms(1_000), 0);
    }

    #[test]
    fn a_pin_keeps_the_plugin_on_until_it_is_typed() {
        let _held = test_lock();
        forget_pin();
        let is_on = || super::super::with(|state| state.master && state.enabled(ID));
        // Without a PIN the switch is an ordinary one.
        super::super::update(|state| state.set_enabled(ID, true));
        super::super::update(|state| state.set_enabled(ID, false));
        assert!(!is_on());
        assert_eq!(take_asked(), None);

        super::super::update(|state| state.set_enabled(ID, true));
        keep(&Record::new("482915").unwrap());
        super::super::update(|state| state.set_enabled(ID, false));
        assert!(is_on());
        let plugin = TurnOff {
            master: false,
            plugin: true,
        };
        assert_eq!(take_asked(), Some(plugin));
        assert_eq!(take_asked(), None);
        super::super::update(|state| state.master = false);
        assert!(is_on());
        assert_eq!(
            take_asked(),
            Some(TurnOff {
                master: true,
                plugin: false
            })
        );
        // Another plugin's change asks for nothing.
        super::super::update(|state| {
            state.set_value(ID, "idleMinutes", &json!(5));
        });
        assert_eq!(take_asked(), None);

        turn_off(plugin);
        assert!(!is_on());
        assert!(!has_pin());
        assert_eq!(take_asked(), None);
    }
}
