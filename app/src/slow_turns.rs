//! A line in the log for every time the window's thread was busy too long to answer, with what kept it: the message or
//! task, its longer steps, and whether the thread was computing or waiting, and for what. The last lines go into a
//! report (`bug_report`), where they are the only trace of a short freeze when the log was off.
//!
//! A line holds kinds of work, places in the source and numbers: no channel, no person, no text.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui::turns::{Detail, SlowTurn};

#[cfg(all(windows, target_arch = "x86_64"))]
mod waits;
#[cfg(all(windows, target_arch = "x86_64"))]
mod watch;

/// A turn this long shows as a stutter: three frames of a 60 Hz screen.
const LIMIT: Duration = Duration::from_millis(50);
/// Lines kept for a report.
const KEPT: usize = 200;
/// This many lines may follow each other in the log, and one more every [`REFILL`].
const BURST: f32 = 6.;
const REFILL: Duration = Duration::from_secs(3);

static LINES: Mutex<Lines> = Mutex::new(Lines {
    kept: VecDeque::new(),
    allowance: None,
    held_back: 0,
    longest_held: Duration::ZERO,
});

struct Lines {
    kept: VecDeque<String>,
    /// The lines the log may take now, and since when.
    allowance: Option<(f32, Instant)>,
    held_back: u32,
    longest_held: Duration,
}

impl Lines {
    /// Keeps the line, and returns it for the log unless the log had enough of them.
    fn add(&mut self, line: String, took: Duration, now: Instant) -> Option<String> {
        if self.kept.len() == KEPT {
            self.kept.pop_front();
        }
        self.kept.push_back(format!(
            "{} {line}",
            chrono::Local::now().format("%H:%M:%S%.3f")
        ));
        let (left, since) = self.allowance.unwrap_or((BURST, now));
        let refilled = now.duration_since(since).as_secs_f32() / REFILL.as_secs_f32();
        let left = (left + refilled).min(BURST);
        if left < 1. {
            self.allowance = Some((left, now));
            self.held_back += 1;
            self.longest_held = self.longest_held.max(took);
            return None;
        }
        self.allowance = Some((left - 1., now));
        let held_back = std::mem::take(&mut self.held_back);
        let longest = std::mem::take(&mut self.longest_held);
        if held_back == 0 {
            return Some(line);
        }
        Some(format!(
            "{line} ({held_back} more before it were left out, the longest {} ms)",
            longest.as_millis()
        ))
    }
}

/// Starts to watch the thread of the windows.
pub(crate) fn start() {
    // A draw is named by the line that asked for it.
    gpui::set_dirty_stamps(true);
    if gpui::turns::set_slow_turn_hook(listed_from().unwrap_or(LIMIT), turn_clock, report) {
        #[cfg(all(windows, target_arch = "x86_64"))]
        watch::start();
    }
}

/// `GRAVECORD_TURNS_FROM=<ms>`: a perf run has the log list every turn from this length on, to see what fills a stretch
/// of time that no single turn explains.
#[cfg(feature = "capture")]
fn listed_from() -> Option<Duration> {
    static FROM: std::sync::OnceLock<Option<Duration>> = std::sync::OnceLock::new();
    *FROM.get_or_init(|| {
        let from = std::env::var("GRAVECORD_TURNS_FROM").ok()?.parse().ok()?;
        Some(Duration::from_millis(from))
    })
}

#[cfg(not(feature = "capture"))]
fn listed_from() -> Option<Duration> {
    None
}

/// The clock is read as each turn begins, and once more at the end of a slow one: the watching thread rests until then.
fn turn_clock() -> Option<(u64, u64)> {
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        watch::faults::read();
        watch::wake();
    }
    thread_clock()
}

fn report(slow: SlowTurn) {
    let now = Instant::now();
    let trimmed = crate::heap_trim::beside(now.checked_sub(slow.took).unwrap_or(now), now);
    #[cfg(all(windows, target_arch = "x86_64"))]
    let seen = watch::seen_since(
        now.checked_sub(slow.took).unwrap_or(now),
        watch::faults::between_reads(),
    );
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let seen = String::new();
    let line = describe(&slow, trimmed) + &seen;
    if listed_from().is_some() {
        tracing::warn!(target: "gravecord::health", "{line}");
        return;
    }
    let logged = LINES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .add(line, slow.took, now);
    if let Some(line) = logged {
        tracing::warn!(target: "gravecord::health", "{line}");
    }
}

/// The kept lines, oldest first, for a report.
pub(crate) fn kept() -> Option<String> {
    let lines = LINES.lock().unwrap_or_else(PoisonError::into_inner);
    if lines.kept.is_empty() {
        return None;
    }
    let mut text = String::new();
    for line in &lines.kept {
        text.push_str(line);
        text.push('\n');
    }
    Some(text)
}

/// One line of a turn: its length, how much of it the thread ran, what it was, its longer steps (each `>` is one step
/// deeper) and its small work added up.
fn describe(slow: &SlowTurn, trimmed: Duration) -> String {
    let mut line = format!("the window was busy for {} ms", slow.took.as_millis());
    if let Some(running) = slow.running {
        let what = match running {
            0.7.. => "computing",
            0.3.. => "computing and waiting",
            _ => "waiting",
        };
        let _ = write!(line, ", {what} (ran {:.0} % of it)", running * 100.);
    }
    let _ = write!(line, ": {}{}", slow.name, named(slow.detail));
    for step in &slow.steps {
        let _ = write!(
            line,
            "; {}{}{} {} ms",
            ">".repeat(step.depth),
            step.name,
            named(step.detail),
            step.took.as_millis()
        );
    }
    let mut tallies: Vec<_> = slow.tallies.iter().collect();
    tallies.sort_by_key(|tally| std::cmp::Reverse(tally.took));
    for (index, tally) in tallies.iter().enumerate() {
        let start = if index == 0 { ". In all: " } else { ", " };
        let _ = write!(line, "{start}{} {}", tally.count, tally.name);
        if tally.took >= Duration::from_millis(1) {
            let _ = write!(line, " in {} ms", tally.took.as_millis());
        }
    }
    if trimmed >= Duration::from_millis(1) {
        let _ = write!(
            line,
            ". The heaps were trimmed for {} ms of it",
            trimmed.as_millis()
        );
    }
    line
}

fn named(detail: Detail) -> String {
    match detail {
        Detail::None => String::new(),
        Detail::At(at) => {
            let file = at.file().rsplit(['/', '\\']).next().unwrap_or_default();
            format!(" ({file}:{})", at.line())
        }
        Detail::View(view) => format!(" {}", crate::ui::regions::name_of(view)),
        Detail::Number(number) => format!(" {number}"),
        // The name of a gateway event; anything else is not repeated.
        Detail::Word(word) => {
            let word = word.as_str();
            let event = |byte: u8| byte.is_ascii_uppercase() || byte == b'_';
            if word.bytes().all(event) {
                format!(" {word}")
            } else {
                " of another kind".to_owned()
            }
        }
    }
}

/// The processor time of the calling thread and the time that has passed, in cycles of the time stamp counter.
#[cfg(all(windows, target_arch = "x86_64"))]
fn thread_clock() -> Option<(u64, u64)> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Threading::GetCurrentThread;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
    }
    let mut cycles = 0u64;
    // SAFETY: the pseudo handle of the calling thread is always valid, and `cycles` outlives the call.
    let known = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) } != 0;
    // SAFETY: every x86-64 processor has the counter.
    known.then(|| (cycles, unsafe { std::arch::x86_64::_rdtsc() }))
}

/// The processor time of the calling thread and the time that has passed, in nanoseconds.
#[cfg(target_os = "linux")]
fn thread_clock() -> Option<(u64, u64)> {
    let read = |clock| {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `time` outlives the call.
        let known = unsafe { libc::clock_gettime(clock, &mut time) } == 0;
        known.then_some(time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64)
    };
    Some((
        read(libc::CLOCK_THREAD_CPUTIME_ID)?,
        read(libc::CLOCK_MONOTONIC)?,
    ))
}

#[cfg(not(any(all(windows, target_arch = "x86_64"), target_os = "linux")))]
fn thread_clock() -> Option<(u64, u64)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::turns::{Step, Tally, Word, step, turn};

    fn slow(ms: u64, running: Option<f32>, steps: Vec<Step>, tallies: Vec<Tally>) -> SlowTurn {
        SlowTurn {
            name: "tasks",
            detail: Detail::None,
            took: Duration::from_millis(ms),
            running,
            steps,
            tallies,
        }
    }

    fn a_step(name: &'static str, detail: Detail, depth: usize, ms: u64) -> Step {
        Step {
            name,
            detail,
            depth,
            at: Duration::ZERO,
            took: Duration::from_millis(ms),
        }
    }

    #[test]
    fn a_line_says_what_ran_and_whether_it_computed() {
        let turn = slow(
            84,
            Some(0.93),
            vec![
                a_step(
                    "dispatch",
                    Detail::Word(Word::new("GUILD_MEMBERS_CHUNK")),
                    0,
                    80,
                ),
                a_step("rows built", Detail::None, 1, 61),
            ],
            vec![
                Tally {
                    name: "elements",
                    count: 4210,
                    took: Duration::ZERO,
                },
                Tally {
                    name: "icons",
                    count: 58,
                    took: Duration::from_millis(41),
                },
            ],
        );
        assert_eq!(
            describe(&turn, Duration::ZERO),
            "the window was busy for 84 ms, computing (ran 93 % of it): tasks; dispatch GUILD_MEMBERS_CHUNK 80 ms; \
             >rows built 61 ms. In all: 58 icons in 41 ms, 4210 elements"
        );
        let waited = describe(
            &slow(120, Some(0.02), Vec::new(), Vec::new()),
            Duration::from_millis(97),
        );
        assert_eq!(
            waited,
            "the window was busy for 120 ms, waiting (ran 2 % of it): tasks. The heaps were trimmed for 97 ms of it"
        );
        assert_eq!(
            describe(&slow(50, None, Vec::new(), Vec::new()), Duration::ZERO),
            "the window was busy for 50 ms: tasks"
        );
    }

    #[test]
    fn a_line_repeats_no_text_it_does_not_know() {
        for text in ["hello there", "123456789012345678", "a#b"] {
            let named = named(Detail::Word(Word::new(text)));
            assert_eq!(named, " of another kind");
        }
        let at = named(Detail::At(std::panic::Location::caller()));
        assert!(at.starts_with(" (slow_turns.rs:"), "{at}");
    }

    #[test]
    fn the_log_takes_a_burst_and_then_a_line_every_few_seconds() {
        let mut lines = Lines {
            kept: VecDeque::new(),
            allowance: None,
            held_back: 0,
            longest_held: Duration::ZERO,
        };
        let start = Instant::now();
        let mut add = |ms: u64, at: Duration| {
            lines.add("busy".to_owned(), Duration::from_millis(ms), start + at)
        };
        for _ in 0..BURST as usize {
            assert_eq!(add(60, Duration::ZERO).as_deref(), Some("busy"));
        }
        assert_eq!(add(70, Duration::ZERO), None);
        assert_eq!(add(190, Duration::from_millis(20)), None);
        assert_eq!(add(65, Duration::from_millis(40)), None);
        assert_eq!(
            add(60, REFILL * 2).as_deref(),
            Some("busy (3 more before it were left out, the longest 190 ms)")
        );
        for _ in 0..KEPT {
            add(60, REFILL * 2);
        }
        assert_eq!(lines.kept.len(), KEPT);
    }

    /// The whole way: a turn of this thread that slept is reported as waiting, with the step it slept in, and is in
    /// what a report takes along.
    #[test]
    fn a_turn_that_slept_is_kept_for_a_report() {
        start();
        {
            let _turn = turn("a turn of the test", Detail::None);
            let _step = step("asleep", Detail::None);
            std::thread::sleep(LIMIT * 4);
        }
        let kept = kept().unwrap();
        let line = kept
            .lines()
            .find(|line| line.contains("a turn of the test"))
            .unwrap();
        assert!(line.contains("; asleep "), "{line}");
        #[cfg(any(all(windows, target_arch = "x86_64"), target_os = "linux"))]
        assert!(line.contains(", waiting (ran "), "{line}");
        #[cfg(all(windows, target_arch = "x86_64"))]
        assert!(line.contains(" times: "), "{line}");
    }
}
