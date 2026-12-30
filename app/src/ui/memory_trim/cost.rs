//! What one pass of the memory timer costs, part by part. The pass runs every few seconds however long the program was
//! not looked at, so what it reads may be on the disk by then: the pages it touches count more than the time it takes
//! while everything is at hand.

use super::super::Root;
use std::cell::RefCell;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Default)]
struct Cost {
    took: Duration,
    pages: u32,
}

#[derive(Default)]
struct Pass {
    parts: Vec<(&'static str, Cost)>,
    since: Option<(Instant, u32)>,
}

thread_local! {
    static PASS: RefCell<Pass> = RefCell::default();
}

/// What the pass did since the last part goes under `name`, while a pass is measured.
pub(super) fn done(name: &'static str) {
    PASS.with_borrow_mut(|pass| {
        let Some((began, pages)) = pass.since else {
            return;
        };
        let cost = Cost {
            took: began.elapsed(),
            pages: pages_brought().wrapping_sub(pages),
        };
        pass.parts.push((name, cost));
        pass.since = Some((Instant::now(), pages_brought()));
    });
}

impl Root {
    /// Runs the timer's pass `passes` times, each after the system took every page of the program out of its reach
    /// (they stay in memory, so bringing one back is quick). A line per part: the fewest pages and the shortest time.
    pub(crate) fn script_trim_cost(&mut self, passes: usize, cx: &mut gpui::App) -> String {
        let mut least: Vec<(&'static str, Cost)> = Vec::new();
        for _ in 0..passes.max(1) {
            take_pages();
            PASS.set(Pass {
                parts: Vec::new(),
                since: Some((Instant::now(), pages_brought())),
            });
            self.trim_memory(cx);
            for (name, cost) in PASS.take().parts {
                match least.iter_mut().find(|(known, _)| *known == name) {
                    Some((_, known)) => {
                        known.took = known.took.min(cost.took);
                        known.pages = known.pages.min(cost.pages);
                    }
                    None => least.push((name, cost)),
                }
            }
        }
        let pages: u32 = least.iter().map(|(_, cost)| cost.pages).sum();
        let took: Duration = least.iter().map(|(_, cost)| cost.took).sum();
        let mut text = format!("{pages} pages in {} us", took.as_micros());
        for (name, cost) in &least {
            let _ = write!(
                text,
                "; {name} {} in {} us",
                cost.pages,
                cost.took.as_micros()
            );
        }
        text
    }
}

/// Pages the program had to bring back or in so far, all its threads together.
#[cfg(windows)]
fn pages_brought() -> u32 {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    // SAFETY: the pseudo handle of the process is always valid, and `counters` holds the `cb` bytes it says.
    let read = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
    read.map_or(0, |()| counters.PageFaultCount)
}

#[cfg(windows)]
fn take_pages() {
    use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
    use windows::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: the pseudo handle of the process is always valid.
    let _ = unsafe { EmptyWorkingSet(GetCurrentProcess()) };
}

#[cfg(not(windows))]
fn pages_brought() -> u32 {
    0
}

#[cfg(not(windows))]
fn take_pages() {}
