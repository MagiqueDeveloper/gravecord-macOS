//! Looks at the thread of the windows from beside while one of its turns lasts long, and notes what it waits for. The
//! thread itself cannot tell afterwards. Between slow turns this only sleeps, and it rests while there are no turns.

use super::waits::{self, Doing};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// A turn is looked at from this age on.
const SLOW: Duration = Duration::from_millis(25);
const PAUSE: Duration = Duration::from_millis(40);
/// Between two looks at the same turn, or a tenth of its age when that is longer.
const BETWEEN: Duration = Duration::from_millis(8);
/// Pauses without a turn after which the thread rests.
const QUIET: u32 = 25;
/// Looks kept; a turn that needs more has said enough.
const KEPT: usize = 128;

static WATCHER: OnceLock<Thread> = OnceLock::new();
static RESTING: AtomicBool = AtomicBool::new(false);
/// Set as a turn begins.
static TURNED: AtomicBool = AtomicBool::new(false);
static SEEN: Mutex<Vec<(Instant, Doing)>> = Mutex::new(Vec::new());

/// Starts to watch the calling thread.
pub(super) fn start() {
    // SAFETY: takes nothing and cannot fail.
    let thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    let spawned = std::thread::Builder::new()
        .name("slow-turns".to_owned())
        .stack_size(64 * 1024)
        .spawn(move || run(thread));
    if let Ok(handle) = spawned {
        let _ = WATCHER.set(handle.thread().clone());
    }
}

/// A turn begins.
pub(super) fn wake() {
    TURNED.store(true, Ordering::Relaxed);
    if RESTING.load(Ordering::Relaxed)
        && RESTING.swap(false, Ordering::AcqRel)
        && let Some(watcher) = WATCHER.get()
    {
        watcher.unpark();
    }
}

fn run(thread: u32) {
    let mut quiet = 0;
    let mut looking = false;
    // The system's table takes about a megabyte: it is held only while a slow turn lasts.
    let mut table = Vec::new();
    loop {
        match gpui::turns::open_for() {
            Some(age) if age >= SLOW => {
                if let Some(doing) = waits::look(&mut table, thread) {
                    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
                    if !std::mem::replace(&mut looking, true) {
                        // What a turn that was not slow enough left behind.
                        seen.clear();
                    }
                    if seen.len() < KEPT {
                        seen.push((Instant::now(), doing));
                    }
                }
                std::thread::sleep(BETWEEN.max(age / 10));
                continue;
            }
            Some(age) => {
                looking = false;
                std::thread::sleep(SLOW - age);
            }
            None => {
                looking = false;
                table = Vec::new();
                std::thread::sleep(PAUSE);
            }
        }
        if TURNED.swap(false, Ordering::Relaxed) || gpui::turns::open_for().is_some() {
            quiet = 0;
            continue;
        }
        quiet += 1;
        if quiet >= QUIET {
            quiet = 0;
            *SEEN.lock().unwrap_or_else(PoisonError::into_inner) = Vec::new();
            RESTING.store(true, Ordering::Release);
            while RESTING.load(Ordering::Acquire) {
                std::thread::park();
            }
        }
    }
}

/// What was seen since `from`, as the end of a line, and forgets all of it.
pub(super) fn seen_since(from: Instant) -> String {
    let mut seen = std::mem::take(&mut *SEEN.lock().unwrap_or_else(PoisonError::into_inner));
    seen.retain(|(at, _)| *at >= from);
    describe(seen.iter().map(|(_, doing)| *doing))
}

fn describe(seen: impl Iterator<Item = Doing>) -> String {
    let mut counts: Vec<(Doing, usize)> = Vec::new();
    for doing in seen {
        match counts.iter_mut().find(|(known, _)| *known == doing) {
            Some((_, count)) => *count += 1,
            None => counts.push((doing, 1)),
        }
    }
    if counts.is_empty() {
        return String::new();
    }
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let looks: usize = counts.iter().map(|(_, count)| count).sum();
    let mut text = format!(". Seen {looks} times:");
    for (index, (doing, count)) in counts.iter().enumerate() {
        let comma = if index == 0 { "" } else { "," };
        let _ = write!(text, "{comma} {} {count}", doing.name());
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_ends_with_what_was_seen_most_first() {
        let seen = [Doing::Running, Doing::PageFromDisk, Doing::PageFromDisk];
        assert_eq!(
            describe(seen.into_iter()),
            ". Seen 3 times: memory read from the disk 2, running 1"
        );
        assert_eq!(describe([].into_iter()), "");
    }
}
