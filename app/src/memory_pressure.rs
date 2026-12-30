//! The memory pressure of the whole system, as the official client reads it: a thread of its own reads
//! `GlobalMemoryStatusEx` every 10 seconds and takes the available physical memory as a percentage of all of it. Under
//! 5 % is critical, under 10 % moderate. A level is sent when the pressure begins or grows from moderate to critical,
//! and again every minute while it lasts; the end of the pressure sends nothing. The main view releases its caches by
//! level (`ui::memory_release`); [`current`] is the latest reading's level.

use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// Between two readings.
const POLL: Duration = Duration::from_secs(10);
/// A level that lasts is sent again after this many milliseconds.
const RESEND_MS: u64 = 60_000;
/// Under this percentage of the physical memory available: critical.
const CRITICAL_PERCENT: u64 = 5;
/// Under this one: moderate.
const MODERATE_PERCENT: u64 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    Normal,
    Moderate,
    Critical,
}

/// The latest reading's level as its index in [`Level`]; normal before the first.
static CURRENT: AtomicU8 = AtomicU8::new(0);

/// The level of the latest reading (normal before the first, and when the thread does not run).
pub(crate) fn current() -> Level {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Level::Moderate,
        2 => Level::Critical,
        _ => Level::Normal,
    }
}

/// Records `level` as the latest reading's.
pub(crate) fn set_current(level: Level) {
    CURRENT.store(level as u8, Ordering::Relaxed);
}

/// The level for `available` of `total` bytes of physical memory. A failed reading or a total of zero is normal.
pub(crate) fn level(reading: Option<(u64, u64)>) -> Level {
    let Some((available, total)) = reading else {
        return Level::Normal;
    };
    if total == 0 {
        return Level::Normal;
    }
    // Integer and truncating, the product saturating, as the official reader computes it.
    let percent = available.saturating_mul(100) / total;
    if percent < CRITICAL_PERCENT {
        Level::Critical
    } else if percent < MODERATE_PERCENT {
        Level::Moderate
    } else {
        Level::Normal
    }
}

/// Whether `now` is sent after `previous` (the last reading's level), `since_sent_ms` after the last send (`None`
/// before the first).
pub(crate) fn sends(previous: Level, now: Level, since_sent_ms: Option<u64>) -> bool {
    if now == Level::Normal {
        return false;
    }
    previous == Level::Normal
        || (previous == Level::Moderate && now == Level::Critical)
        || since_sent_ms.is_none_or(|since| since >= RESEND_MS)
}

/// Starts the thread; the levels it sends come out of the receiver.
pub(crate) fn start() -> UnboundedReceiver<Level> {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let _ = std::thread::Builder::new()
        .name("memory-monitor".to_owned())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut previous = Level::Normal;
            let mut sent: Option<std::time::Instant> = None;
            loop {
                std::thread::sleep(POLL);
                let sample = now();
                set_current(sample);
                let since = sent.map(|at| at.elapsed().as_millis() as u64);
                if sends(previous, sample, since) {
                    if sender.send(sample).is_err() {
                        break;
                    }
                    sent = Some(std::time::Instant::now());
                }
                previous = sample;
            }
        });
    receiver
}

/// The level at this moment, read on the calling thread.
pub(crate) fn now() -> Level {
    let sampled = level(reading());
    #[cfg(target_os = "macos")]
    {
        let kernel = macos::kernel_pressure_level();
        if (kernel as u8) > (sampled as u8) {
            return kernel;
        }
    }
    sampled
}

/// Available and total physical memory, in bytes.
#[cfg(windows)]
fn reading() -> Option<(u64, u64)> {
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe { GlobalMemoryStatusEx(&mut status) }.ok()?;
    Some((status.ullAvailPhys, status.ullTotalPhys))
}

/// Available and total physical memory, in bytes, via Mach `host_statistics64` and `sysctlbyname("hw.memsize")`.
#[cfg(target_os = "macos")]
fn reading() -> Option<(u64, u64)> {
    macos::reading()
}

#[cfg(target_os = "macos")]
mod macos {
    use super::Level;
    use std::ffi::{c_char, c_void};
    use std::mem::{MaybeUninit, size_of};
    use std::sync::OnceLock;

    const HOST_VM_INFO64: i32 = 4;
    const KERN_SUCCESS: i32 = 0;
    // XNU `NOTE_MEMORYSTATUS_PRESSURE_{NORMAL,WARN,CRITICAL}` (1, 2, 4).
    const PRESSURE_WARN: i32 = 2;
    const PRESSURE_CRITICAL: i32 = 4;

    // Matches `struct vm_statistics64` rev1 from `<mach/vm_statistics.h>` (38 `integer_t` words).
    #[repr(C)]
    #[allow(dead_code)]
    struct VmStatistics64 {
        free_count: u32,
        active_count: u32,
        inactive_count: u32,
        wire_count: u32,
        zero_fill_count: u64,
        reactivations: u64,
        pageins: u64,
        pageouts: u64,
        faults: u64,
        cow_faults: u64,
        lookups: u64,
        hits: u64,
        purges: u64,
        purgeable_count: u32,
        speculative_count: u32,
        decompressions: u64,
        compressions: u64,
        swapins: u64,
        swapouts: u64,
        compressor_page_count: u32,
        throttled_count: u32,
        external_page_count: u32,
        internal_page_count: u32,
        total_uncompressed_pages_in_compressor: u64,
    }

    const HOST_VM_INFO64_REV1_COUNT: u32 = (size_of::<VmStatistics64>() / size_of::<u32>()) as u32;
    const _: () = assert!(HOST_VM_INFO64_REV1_COUNT == 38);

    unsafe extern "C" {
        fn mach_host_self() -> u32;
        fn host_page_size(host: u32, out_page_size: *mut usize) -> i32;
        fn host_statistics64(
            host: u32,
            flavor: i32,
            host_info_out: *mut i32,
            host_info_out_cnt: *mut u32,
        ) -> i32;
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *const c_void,
            newlen: usize,
        ) -> i32;
    }

    pub(super) fn reading() -> Option<(u64, u64)> {
        // Cache the Mach host port once so repeated polls never leak Mach send rights.
        static HOST: OnceLock<u32> = OnceLock::new();
        let host = *HOST.get_or_init(|| unsafe { mach_host_self() });

        let mut total: u64 = 0;
        let mut total_len = size_of::<u64>();
        let ok = unsafe {
            sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&raw mut total).cast(),
                &mut total_len,
                std::ptr::null(),
                0,
            )
        };
        if ok != 0 || total == 0 {
            return None;
        }

        let mut page_size: usize = 0;
        if unsafe { host_page_size(host, &mut page_size) } != KERN_SUCCESS || page_size == 0 {
            return None;
        }

        let mut stats = MaybeUninit::<VmStatistics64>::zeroed();
        let mut count = HOST_VM_INFO64_REV1_COUNT;
        let status = unsafe {
            host_statistics64(
                host,
                HOST_VM_INFO64,
                stats.as_mut_ptr().cast(),
                &mut count,
            )
        };
        if status != KERN_SUCCESS {
            return None;
        }
        // SAFETY: `host_statistics64` initialized the `VmStatistics64` struct on `KERN_SUCCESS`.
        let stats = unsafe { stats.assume_init() };
        // Non-reclaimable memory (Activity Monitor "Memory Used"): anonymous minus purgeable + wired + compressed.
        let used_pages = u64::from(stats.internal_page_count.saturating_sub(stats.purgeable_count))
            .saturating_add(u64::from(stats.wire_count))
            .saturating_add(u64::from(stats.compressor_page_count));
        let used_bytes = used_pages.saturating_mul(page_size as u64);
        let available = total.saturating_sub(used_bytes);
        Some((available, total))
    }

    pub(super) fn kernel_pressure_level() -> Level {
        let mut value: i32 = 0;
        let mut len = size_of::<i32>();
        let ok = unsafe {
            sysctlbyname(
                c"kern.memorystatus_vm_pressure_level".as_ptr(),
                (&raw mut value).cast(),
                &mut len,
                std::ptr::null(),
                0,
            )
        };
        if ok != 0 {
            return Level::Normal;
        }
        if value >= PRESSURE_CRITICAL {
            Level::Critical
        } else if value >= PRESSURE_WARN {
            Level::Moderate
        } else {
            Level::Normal
        }
    }
}

/// Available and total physical memory, in bytes (`MemAvailable` and `MemTotal`).
#[cfg(not(any(windows, target_os = "macos")))]
fn reading() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let field = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| {
                rest.trim()
                    .trim_end_matches("kB")
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .map(|kib| kib * 1024)
    };
    Some((field("MemAvailable:")?, field("MemTotal:")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    #[test]
    fn the_levels_follow_the_available_percentage() {
        assert_eq!(level(Some((GIB, 16 * GIB))), Level::Moderate);
        assert_eq!(level(Some((2 * GIB, 16 * GIB))), Level::Normal);
        // 0.799 GiB of 16: 4 % once truncated.
        assert_eq!(level(Some((GIB * 4 / 5, 16 * GIB))), Level::Critical);
        assert_eq!(level(Some((5, 100))), Level::Moderate);
        assert_eq!(level(Some((4, 100))), Level::Critical);
        assert_eq!(level(Some((9, 100))), Level::Moderate);
        assert_eq!(level(Some((10, 100))), Level::Normal);
    }

    #[test]
    fn a_failed_or_empty_reading_is_normal() {
        assert_eq!(level(None), Level::Normal);
        assert_eq!(level(Some((0, 0))), Level::Normal);
    }

    #[test]
    fn a_level_is_sent_when_it_begins_grows_or_lasts_a_minute() {
        use Level::*;
        assert!(sends(Normal, Moderate, None));
        assert!(sends(Normal, Critical, Some(1_000)));
        assert!(sends(Moderate, Critical, Some(10_000)));
        assert!(!sends(Moderate, Moderate, Some(10_000)));
        assert!(!sends(Critical, Moderate, Some(10_000)));
        assert!(!sends(Critical, Critical, Some(59_999)));
        assert!(sends(Critical, Critical, Some(60_000)));
        assert!(sends(Moderate, Moderate, Some(60_000)));
        assert!(!sends(Critical, Normal, Some(120_000)));
        assert!(!sends(Normal, Normal, None));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_reading_returns_physical_memory_bounds() {
        let (available, total) = reading().expect("macOS memory reading succeeds");
        assert!(total > 0);
        assert!(available <= total);
    }
}
