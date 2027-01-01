//! Looks at the thread of the windows from beside while one of its turns lasts long, and notes what it waits for. The
//! thread itself cannot tell afterwards. Between slow turns this only sleeps, and it rests while there are no turns.

use super::waits::{self, Doing, Look};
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
static SEEN: Mutex<Vec<(Instant, Look)>> = Mutex::new(Vec::new());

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
                if let Some(look) = waits::look(&mut table, thread) {
                    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
                    if !std::mem::replace(&mut looking, true) {
                        // What a turn that was not slow enough left behind.
                        seen.clear();
                    }
                    if seen.len() < KEPT {
                        seen.push((Instant::now(), look));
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

/// How often the process had to be given a page of memory (a page fault), from the disk or not. Many of them that did not
/// come from the disk say that memory is taken and given back all the time, which holds every thread up.
pub(super) mod faults {
    use std::cell::Cell;
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;

    thread_local! {
        /// The count at the last two reads.
        static READS: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    }

    /// Reads the count: a third of a microsecond.
    pub(crate) fn read() {
        let mut counters = PROCESS_MEMORY_COUNTERS::default();
        let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        // SAFETY: the process's own handle, and a local of the size given.
        if unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) }.is_ok() {
            READS.set((READS.get().1, counters.PageFaultCount));
        }
    }

    /// How many there were between the last two reads: the beginning and the end of a slow turn.
    pub(crate) fn between_reads() -> u32 {
        let (from, to) = READS.get();
        to.wrapping_sub(from)
    }
}

/// What was seen since `from`, as the end of a line with the page faults of the turn, and forgets all of it.
pub(super) fn seen_since(from: Instant, faults: u32) -> String {
    let mut seen = std::mem::take(&mut *SEEN.lock().unwrap_or_else(PoisonError::into_inner));
    seen.retain(|(at, _)| *at >= from);
    let looks: Vec<Look> = seen.iter().map(|(_, look)| *look).collect();
    describe(&looks, faults)
}

fn describe(seen: &[Look], faults: u32) -> String {
    let mut counts: Vec<(Doing, usize)> = Vec::new();
    for look in seen {
        match counts.iter_mut().find(|(known, _)| *known == look.doing) {
            Some((_, count)) => *count += 1,
            None => counts.push((look.doing, 1)),
        }
    }
    let mut text = String::new();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    if !counts.is_empty() {
        let _ = write!(text, ". Seen {} times:", seen.len());
    }
    for (index, (doing, count)) in counts.iter().enumerate() {
        let comma = if index == 0 { "" } else { "," };
        let _ = write!(text, "{comma} {} {count}", doing.name());
    }
    let read = match seen {
        [first, .., last] => last.read.wrapping_sub(first.read),
        _ => 0,
    };
    if faults.max(read) > 0 {
        let _ = write!(
            text,
            ". Page faults of the program meanwhile: {}",
            faults.max(read)
        );
    }
    if read > 0 {
        let _ = write!(text, ", at least {read} of them read from the disk");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_ends_with_what_was_seen_most_first() {
        let look = |doing, read| Look { doing, read };
        assert_eq!(
            describe(
                &[
                    look(Doing::Running, 7),
                    look(Doing::Disk, 7),
                    look(Doing::Disk, 7)
                ],
                0
            ),
            ". Seen 3 times: the disk or a driver 2, running 1"
        );
        assert_eq!(
            describe(&[look(Doing::Disk, 7), look(Doing::Disk, 319)], 350),
            ". Seen 2 times: the disk or a driver 2. Page faults of the program meanwhile: 350, at least 312 of them read from the disk"
        );
        assert_eq!(
            describe(&[], 10_700),
            ". Page faults of the program meanwhile: 10700"
        );
        assert_eq!(describe(&[], 0), "");
    }

    #[test]
    fn the_page_faults_of_a_turn_are_counted() {
        const PAGES: usize = 2000;
        faults::read();
        let mut fresh: Vec<u8> = Vec::with_capacity(PAGES * 4096);
        for page in fresh.spare_capacity_mut().chunks_mut(4096) {
            page[0].write(1);
        }
        faults::read();
        let counted = faults::between_reads();
        assert!(counted as usize >= PAGES * 9 / 10, "{counted} page faults");
    }
}
