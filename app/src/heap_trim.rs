//! Gives the free pages of the process heaps back to the system. Rust's allocator here is `System`, which is the
//! process heap (`HeapAlloc`) on Windows and glibc malloc on Linux, below the small blocks (Windows) and large trees
//! `dc_proto::scratch` serves; the C and C++ libraries may keep their own heaps.
//! A heap keeps pages it once committed after the blocks on them are freed, so memory used for a moment (a decode, a
//! parse, a screen that was left) stays counted against the process. The official client runs a thread named
//! `malloc-trim` that asks every heap of the process to decommit its free pages every 5 seconds, unconditionally; this
//! is the same thread. A release of caches ([`wake`]) runs the call at once, so what was just freed leaves without
//! waiting for the next tick.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Between two calls.
const INTERVAL: Duration = Duration::from_secs(5);

/// Calls made, their total and their longest time in microseconds.
static CALLS: AtomicU64 = AtomicU64::new(0);
static TOTAL_US: AtomicU64 = AtomicU64::new(0);
static LONGEST_US: AtomicU64 = AtomicU64::new(0);

#[cfg(any(windows, all(target_os = "linux", target_env = "gnu")))]
static THREAD: std::sync::OnceLock<std::thread::Thread> = std::sync::OnceLock::new();

/// When the latest call began, and when it ended unless it still runs.
static LATEST: Mutex<Option<(Instant, Option<Instant>)>> = Mutex::new(None);

/// How much of the time from `from` to `to` the latest call took. It holds each heap's lock for a while, and a thread
/// that allocates waits for it.
pub(crate) fn beside(from: Instant, to: Instant) -> Duration {
    let latest = *LATEST.lock().unwrap_or_else(PoisonError::into_inner);
    latest.map_or(Duration::ZERO, |(began, ended)| {
        ended
            .unwrap_or(to)
            .min(to)
            .saturating_duration_since(began.max(from))
    })
}

/// Starts the thread, once.
pub(crate) fn start() {
    #[cfg(all(windows, feature = "capture"))]
    if crate::perf::legacy("heaptrim") {
        return;
    }
    #[cfg(windows)]
    {
        if THREAD.get().is_some() {
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("malloc-trim".to_owned())
            .stack_size(64 * 1024)
            .spawn(|| {
                windows_impl::lower_priority();
                loop {
                    // An early `wake` ends the wait; a spurious wake-up only trims sooner.
                    std::thread::park_timeout(INTERVAL);
                    let started = begin();
                    windows_impl::optimize_heaps();
                    dc_proto::scratch::release_empty();
                    record(started);
                }
            });
        if let Ok(handle) = spawned {
            let _ = THREAD.set(handle.thread().clone());
        }
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        if THREAD.get().is_some() {
            return;
        }
        // Limit glibc malloc arenas. The default (8 * cores) can retain a lot of fragmented
        // heap across gravecord's many threads; a smaller cap trades a bit of allocator
        // contention for much lower steady-state RSS.
        unsafe {
            libc::mallopt(libc::M_ARENA_MAX, 2);
        }
        let spawned = std::thread::Builder::new()
            .name("malloc-trim".to_owned())
            .stack_size(64 * 1024)
            .spawn(|| {
                loop {
                    // An early `wake` ends the wait; a spurious wake-up only trims sooner.
                    std::thread::park_timeout(INTERVAL);
                    let started = begin();
                    // Return free heap pages to the OS. This is the glibc analogue of Windows'
                    // HeapOptimizeResources used above; it is a no-op on allocators that do not support it.
                    unsafe {
                        libc::malloc_trim(0);
                    }
                    record(started);
                }
            });
        if let Ok(handle) = spawned {
            let _ = THREAD.set(handle.thread().clone());
        }
    }
}

/// Runs the call now on the thread, not on the caller's.
pub(crate) fn wake() {
    #[cfg(any(windows, all(target_os = "linux", target_env = "gnu")))]
    if let Some(thread) = THREAD.get() {
        thread.unpark();
    }
}

#[cfg(any(windows, all(target_os = "linux", target_env = "gnu")))]
fn begin() -> Instant {
    let now = Instant::now();
    *LATEST.lock().unwrap_or_else(PoisonError::into_inner) = Some((now, None));
    now
}

#[cfg(any(windows, all(target_os = "linux", target_env = "gnu")))]
fn record(started: Instant) {
    let now = Instant::now();
    *LATEST.lock().unwrap_or_else(PoisonError::into_inner) = Some((started, Some(now)));
    let us = now.duration_since(started).as_micros() as u64;
    CALLS.fetch_add(1, Ordering::Relaxed);
    TOTAL_US.fetch_add(us, Ordering::Relaxed);
    LONGEST_US.fetch_max(us, Ordering::Relaxed);
}

/// The calls so far, for the perf harness.
#[cfg_attr(not(feature = "capture"), allow(dead_code))]
pub(crate) fn stats() -> String {
    format!(
        "heap_trim_calls={} heap_trim_total_us={} heap_trim_longest_us={}",
        CALLS.load(Ordering::Relaxed),
        TOTAL_US.load(Ordering::Relaxed),
        LONGEST_US.load(Ordering::Relaxed)
    )
}

#[cfg(windows)]
mod windows_impl {
    use windows::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };

    /// Below normal: under the UI and the audio threads. Not idle or background mode, so a call holding a heap's
    /// lock is never left waiting behind ordinary work while another thread waits for that lock.
    pub(super) fn lower_priority() {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }

    /// `HEAP_OPTIMIZE_RESOURCES_INFORMATION`. Its fields are read by the system, through the pointer.
    #[repr(C)]
    #[allow(dead_code)]
    pub(super) struct OptimizeResources {
        pub(super) version: u32,
        pub(super) flags: u32,
    }

    /// `HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION`.
    pub(super) const VERSION: u32 = 1;

    /// `HeapSetInformation(NULL, HeapOptimizeResources, &{Version = 1}, 8)`: a null heap is every heap of the process.
    pub(super) fn optimize_heaps() {
        let info = OptimizeResources {
            version: VERSION,
            flags: 0,
        };
        unsafe {
            let _ = HeapSetInformation(
                None,
                HeapOptimizeResources,
                Some(std::ptr::from_ref(&info).cast()),
                std::mem::size_of::<OptimizeResources>(),
            );
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::windows_impl::{OptimizeResources, VERSION, optimize_heaps};
    use super::*;

    #[test]
    fn a_slow_moment_knows_how_much_of_it_the_trim_took() {
        let began = begin();
        let ms = Duration::from_millis;
        assert_eq!(beside(began + ms(10), began + ms(40)), ms(30));
        record(began);
        let latest = LATEST.lock().unwrap().unwrap();
        let ended = latest.1.unwrap();
        assert_eq!(beside(began, ended + ms(50)), ended - began);
        assert_eq!(beside(ended + ms(10), ended + ms(50)), Duration::ZERO);
    }

    #[test]
    fn the_call_passes_version_1_in_8_bytes() {
        assert_eq!(VERSION, 1);
        assert_eq!(std::mem::size_of::<OptimizeResources>(), 8);
        optimize_heaps();
    }
}
