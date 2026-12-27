//! The process counters of the memory report on Linux: what the kernel holds for the process (`/proc/self/status` and
//! `/proc/self/smaps`), what glibc's malloc has of it, and how much of that this program's own code allocated.
//! Anonymous memory is counted with what of it was swapped out. Of a mapped file only the last part of its path is
//! written, so no folder of the user's is named.

use super::{Process, mib};
use dc_proto::scratch;

/// How many names, and how many single unnamed mappings, are listed.
const LISTED: usize = 12;

/// glibc maps every arena but the first at a multiple of this, and never a larger one.
const ARENA: usize = 64 << 20;

const SEGMENT: u64 = 1 << 20;

pub(super) fn process() -> Process {
    let read = |name: &str| std::fs::read_to_string(name).unwrap_or_default();
    let status = Status::parse(&read("/proc/self/status"));
    let mappings = parse_smaps(&read("/proc/self/smaps"));
    describe(
        &status,
        &mappings,
        Malloc::now(),
        scratch::segments_in_use(),
        scratch::counted(),
    )
}

fn describe(
    status: &Status,
    mappings: &[Mapping],
    malloc: Malloc,
    segments: usize,
    rust: Option<usize>,
) -> Process {
    let anonymous: u64 = mappings.iter().map(|mapping| mapping.anonymous).sum();
    let swapped: u64 = mappings.iter().map(|mapping| mapping.swapped).sum();
    let in_arenas: u64 = mappings
        .iter()
        .filter(|mapping| mapping.is_arena())
        .map(Mapping::held)
        .sum();
    let held = in_arenas + malloc.mapped;
    let used = malloc.used + malloc.mapped;
    let mut text = format!(
        "process (exact): anonymous {} ({} resident, {} swapped out), file pages {}, shared memory {}, resident {} (peak {}), huge pages {}, threads {}\n",
        mib(anonymous + swapped),
        mib(anonymous),
        mib(swapped),
        mib(status.file),
        mib(status.shared),
        mib(status.resident),
        mib(status.peak),
        mib(mappings.iter().map(|mapping| mapping.huge).sum()),
        status.threads
    );
    text.push_str(&format!(
        "malloc (exact, all arenas; the graphics driver and the C libraries use it too): allocated {}, of it {} in {} blocks mapped on their own; free between the blocks {}, given back or not\n",
        mib(used),
        mib(malloc.mapped),
        malloc.mapped_blocks,
        mib(malloc.free)
    ));
    text.push_str(&format!(
        "malloc memory (estimate): {} held, {} of it free. Counted as allocated: freed blocks a thread keeps for itself. Not counted: the segments below and what a library maps itself\n",
        mib(held),
        mib(held.saturating_sub(used))
    ));
    if let Some(rust) = rust {
        text.push_str(&format!(
            "malloc allocated by whom (exact): this program's Rust code {}, the graphics driver and other libraries {}\n",
            mib(rust as u64),
            mib(used.saturating_sub(rust as u64))
        ));
    }
    text.push_str(&format!(
        "segments of large trees (exact): {segments}, {}\n",
        mib(segments as u64 * SEGMENT)
    ));
    let named: Vec<String> = by_name(mappings)
        .iter()
        .take(LISTED)
        .map(|(name, count, bytes)| format!("{name} {} in {count}", mib(*bytes)))
        .collect();
    text.push_str(&format!(
        "anonymous memory by mapping (exact): {}\n",
        named.join(", ")
    ));
    let mut unnamed: Vec<&Mapping> = mappings
        .iter()
        .filter(|mapping| mapping.name.is_empty() && mapping.held() >= super::LISTED_BLOCK)
        .collect();
    unnamed.sort_by_key(|mapping| std::cmp::Reverse(mapping.held()));
    if !unnamed.is_empty() {
        let listed: Vec<String> = unnamed
            .iter()
            .take(LISTED)
            .map(|mapping| {
                format!(
                    "{} of {}{}",
                    mib(mapping.held()),
                    mib(mapping.size),
                    if mapping.is_arena() {
                        " (malloc arena)"
                    } else {
                        ""
                    }
                )
            })
            .collect();
        text.push_str(&format!(
            "largest unnamed mappings (exact): {}\n",
            listed.join(", ")
        ));
    }
    Process {
        working_set: status.resident,
        private_working_set: anonymous,
        private: anonymous + swapped,
        heap_committed: held,
        heap_allocated: used,
        threads: status.threads,
        system: Some(text),
        ..Process::default()
    }
}

/// The counters of `/proc/self/status`, in bytes.
#[derive(Debug, Default, PartialEq, Eq)]
struct Status {
    resident: u64,
    peak: u64,
    file: u64,
    shared: u64,
    threads: usize,
}

impl Status {
    fn parse(text: &str) -> Self {
        let mut status = Self::default();
        for line in text.lines() {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            match name {
                "VmRSS" => status.resident = kib(value),
                "VmHWM" => status.peak = kib(value),
                "RssFile" => status.file = kib(value),
                "RssShmem" => status.shared = kib(value),
                "Threads" => status.threads = value.trim().parse().unwrap_or(0),
                _ => {}
            }
        }
        status
    }
}

/// `"  12 kB"` in bytes.
fn kib(value: &str) -> u64 {
    let number = value.trim().trim_end_matches("kB").trim_end();
    number.parse::<u64>().map_or(0, |kib| kib * 1024)
}

/// One mapping of `/proc/self/smaps`, in bytes.
#[derive(Debug, Default, PartialEq, Eq)]
struct Mapping {
    start: usize,
    size: u64,
    /// Empty for memory without a name; the file name alone of a path.
    name: String,
    anonymous: u64,
    swapped: u64,
    huge: u64,
}

impl Mapping {
    fn held(&self) -> u64 {
        self.anonymous + self.swapped
    }

    /// Whether glibc's malloc cuts its blocks from this mapping.
    fn is_arena(&self) -> bool {
        self.name == "[heap]"
            || (self.name.is_empty()
                && self.start.is_multiple_of(ARENA)
                && self.size <= ARENA as u64)
    }
}

fn parse_smaps(text: &str) -> Vec<Mapping> {
    let mut mappings: Vec<Mapping> = Vec::new();
    for line in text.lines() {
        if let Some(mapping) = parse_header(line) {
            mappings.push(mapping);
        } else if let (Some(mapping), Some((name, value))) =
            (mappings.last_mut(), line.split_once(':'))
        {
            match name {
                "Anonymous" => mapping.anonymous = kib(value),
                "Swap" => mapping.swapped = kib(value),
                "AnonHugePages" => mapping.huge = kib(value),
                _ => {}
            }
        }
    }
    mappings
}

/// `start-end permissions offset device inode   name`, where the name may hold spaces or be missing.
fn parse_header(line: &str) -> Option<Mapping> {
    let (range, rest) = line.split_once(' ')?;
    let (start, end) = range.split_once('-')?;
    let start = usize::from_str_radix(start, 16).ok()?;
    let end = usize::from_str_radix(end, 16).ok()?;
    let mut name = rest;
    for _ in 0..4 {
        name = name
            .trim_start()
            .split_once(' ')
            .map_or("", |(_, rest)| rest);
    }
    let name = name.trim();
    Some(Mapping {
        start,
        size: end.checked_sub(start)? as u64,
        name: name.rsplit('/').next().unwrap_or_default().to_owned(),
        ..Mapping::default()
    })
}

/// The names holding anonymous memory with their number of mappings, those holding the most first.
fn by_name(mappings: &[Mapping]) -> Vec<(&str, usize, u64)> {
    let mut names = std::collections::HashMap::<&str, (usize, u64)>::new();
    for mapping in mappings.iter().filter(|mapping| mapping.held() > 0) {
        let (count, bytes) = names.entry(&mapping.name).or_default();
        *count += 1;
        *bytes += mapping.held();
    }
    let mut names: Vec<_> = names
        .into_iter()
        .map(|(name, (count, bytes))| {
            (if name.is_empty() { "unnamed" } else { name }, count, bytes)
        })
        .collect();
    names.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(b.0)));
    names
}

/// What glibc's malloc says of itself, over all arenas, in bytes.
#[derive(Clone, Copy, Default)]
struct Malloc {
    /// In blocks handed out from the arenas.
    used: u64,
    /// Between those blocks. The pages in there that were given back count too.
    free: u64,
    /// In blocks with a mapping of their own.
    mapped: u64,
    mapped_blocks: usize,
}

impl Malloc {
    #[cfg(target_env = "gnu")]
    fn now() -> Self {
        // SAFETY: it only reads the counters of the allocator, under its own locks.
        let info = unsafe { libc::mallinfo2() };
        Self {
            used: info.uordblks as u64,
            free: info.fordblks as u64,
            mapped: info.hblkhd as u64,
            mapped_blocks: info.hblks,
        }
    }

    #[cfg(not(target_env = "gnu"))]
    fn now() -> Self {
        Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMAPS: &str = "\
55d0c0000000-55d0c0400000 r-xp 00001000 00:2f 42       /home/someone/My Apps/gravecord
Rss:                4096 kB
Anonymous:             0 kB
Swap:                  0 kB
55d0c0400000-55d0c0500000 rw-p 00401000 00:2f 42       /home/someone/My Apps/gravecord
Rss:                1024 kB
Anonymous:           512 kB
Swap:                256 kB
55d0c1000000-55d0cb000000 rw-p 00000000 00:00 0        [heap]
Anonymous:        102400 kB
AnonHugePages:      2048 kB
Swap:              20480 kB
7f0000000000-7f0004000000 rw-p 00000000 00:00 0 
Anonymous:         10240 kB
Swap:                  0 kB
7f0008100000-7f0010000000 rw-p 00000000 00:00 0
Anonymous:         30720 kB
Swap:               1024 kB
7f0020000000-7f0020010000 rw-s 00000000 00:06 9        /dev/nvidiactl
Anonymous:             0 kB
VmFlags: rd wr sh mr mw me ms
";

    #[test]
    fn mappings_are_read_with_the_last_part_of_their_path() {
        let mappings = parse_smaps(SMAPS);
        let names: Vec<&str> = mappings
            .iter()
            .map(|mapping| mapping.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["gravecord", "gravecord", "[heap]", "", "", "nvidiactl"]
        );
        assert_eq!(mappings[2].size, 160 << 20);
        assert_eq!(mappings[2].held(), 120 << 20);
        assert_eq!(mappings[2].huge, 2 << 20);
        assert_eq!(
            by_name(&mappings),
            [
                ("[heap]", 1, 120 << 20),
                ("unnamed", 2, 41 << 20),
                ("gravecord", 1, 768 << 10)
            ]
        );
        let arenas: Vec<bool> = mappings.iter().map(Mapping::is_arena).collect();
        assert_eq!(arenas, [false, false, true, true, false, false]);
    }

    #[test]
    fn the_counters_of_the_status_are_read() {
        let status = Status::parse(
            "Name:\tgravecord\nVmHWM:\t  400 kB\nVmRSS:\t  300 kB\nRssFile:\t  100 kB\nRssShmem:\t  8 kB\nThreads:\t41\n",
        );
        let expected = Status {
            resident: 300 << 10,
            peak: 400 << 10,
            file: 100 << 10,
            shared: 8 << 10,
            threads: 41,
        };
        assert_eq!(status, expected);
    }

    #[test]
    fn the_report_tells_our_blocks_from_free_memory_and_from_the_libraries() {
        let malloc = Malloc {
            used: 100 << 20,
            free: 60 << 20,
            mapped: 5 << 20,
            mapped_blocks: 2,
        };
        let process = describe(
            &Status::default(),
            &parse_smaps(SMAPS),
            malloc,
            3,
            Some(40 << 20),
        );
        let text = super::super::render(&process, &[], false, 7, "periodic");
        for expected in [
            "periodic, 7 s after start, window focused",
            "anonymous 161.8 MiB (140.5 MiB resident, 21.2 MiB swapped out)",
            "allocated 105.0 MiB, of it 5.0 MiB in 2 blocks mapped on their own; free between the blocks 60.0 MiB",
            // [heap] and the arena, and the blocks mapped on their own.
            "135.0 MiB held, 30.0 MiB of it free",
            "Rust code 40.0 MiB, the graphics driver and other libraries 65.0 MiB",
            "segments of large trees (exact): 3, 3.0 MiB",
            "[heap] 120.0 MiB in 1, unnamed 41.0 MiB in 2, gravecord 0.8 MiB in 1",
            "31.0 MiB of 127.0 MiB, 10.0 MiB of 64.0 MiB (malloc arena)",
            "private outside the heaps: 26.8 MiB",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        assert!(
            !text.contains("someone") && !text.contains("working set"),
            "{text}"
        );
    }

    #[test]
    fn the_running_process_is_described() {
        let process = process();
        assert!(process.working_set > 0 && process.threads > 0 && process.heap_allocated > 0);
        assert!(process.system.is_some());
    }
}
