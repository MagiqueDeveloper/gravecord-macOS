//! What a thread that does not run is waiting for, as the system's own table of threads says it.

/// What a thread does at one moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Doing {
    Running,
    /// It could run, and no processor is free for it.
    NoProcessor,
    /// The system fetches memory for it.
    PageFromDisk,
    /// The system is busy with the memory of the process or of the machine.
    Memory,
    /// A lock of the program that another thread holds.
    Lock,
    /// A lock inside the system.
    SystemLock,
    /// A file, a driver, or memory that is on the disk (a part of the program not used yet, or memory paged out): the
    /// system gives one reason for all of them, and [`Look::read`] tells them apart.
    Disk,
    /// An event, a process or a thread it asked the system to wait for.
    Event,
    /// Another thread or process that has to answer.
    Answer,
    Asleep,
    /// Something else, by the number the system gives it.
    Other(u32),
}

impl Doing {
    /// From `ThreadState` and `WaitReason` (`KTHREAD_STATE` and `KWAIT_REASON` of `wdm.h`).
    pub(super) fn from_system(state: u32, reason: u32) -> Self {
        match (state, reason) {
            (2, _) => Self::Running,
            (1 | 3 | 7, _) => Self::NoProcessor,
            (_, 2 | 9 | 39) => Self::PageFromDisk,
            (_, 1 | 3 | 8 | 10 | 18 | 19) => Self::Memory,
            (_, 37) => Self::Lock,
            (_, 27..=29 | 34..=36) => Self::SystemLock,
            (_, 0 | 7) => Self::Disk,
            (_, 6 | 13) => Self::Event,
            (_, 15..=17) => Self::Answer,
            (_, 4 | 11) => Self::Asleep,
            (_, reason) => Self::Other(reason),
        }
    }

    pub(super) fn name(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Running => "running".into(),
            Self::NoProcessor => "no processor free".into(),
            Self::PageFromDisk => "memory read from the disk".into(),
            Self::Memory => "the system's memory work".into(),
            Self::Lock => "a lock".into(),
            Self::SystemLock => "a lock of the system".into(),
            Self::Disk => "the disk or a driver".into(),
            Self::Event => "an event".into(),
            Self::Answer => "an answer".into(),
            Self::Asleep => "asleep".into(),
            Self::Other(reason) => format!("wait reason {reason}").into(),
        }
    }
}

/// One look at a thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Look {
    pub(super) doing: Doing,
    /// How often this process has had to wait for memory from the disk since it started, all its threads together.
    pub(super) read: u32,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(
        class: u32,
        information: *mut u8,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

/// What the thread of this process does now. `table` is kept between looks: it takes the system's whole table.
pub(super) fn look(table: &mut Vec<u64>, thread: u32) -> Option<Look> {
    const PROCESSES: u32 = 5;
    const TOO_SHORT: i32 = 0xC000_0004_u32 as i32;
    for _ in 0..4 {
        let length = u32::try_from(table.len() * 8).ok()?;
        let mut needed = 0;
        // SAFETY: the system writes at most `length` bytes into `table`, which has that many.
        let status = unsafe {
            NtQuerySystemInformation(PROCESSES, table.as_mut_ptr().cast(), length, &mut needed)
        };
        if status >= 0 {
            return find(table, u64::from(std::process::id()), u64::from(thread));
        }
        if status != TOO_SHORT {
            return None;
        }
        // Room for the threads that start in between.
        table.resize(needed as usize / 8 + 8 * 1024, 0);
    }
    None
}

/// Finds a thread in a table of `SYSTEM_PROCESS_INFORMATION`, each followed by its `SYSTEM_THREAD_INFORMATION`s (the
/// layout of 64-bit Windows).
fn find(table: &[u64], process: u64, thread: u64) -> Option<Look> {
    const THREADS: usize = 32;
    const THREAD: usize = 10;
    let mut at = 0;
    loop {
        let head = *table.get(at)?;
        let (next, threads) = (head as u32 as usize / 8, (head >> 32) as usize);
        if *table.get(at + 10)? == process {
            return (0..threads).find_map(|index| {
                let from = at + THREADS + index * THREAD;
                let entry = table.get(from..from + THREAD)?;
                (entry[6] == thread).then(|| Look {
                    doing: Doing::from_system((entry[8] >> 32) as u32, entry[9] as u32),
                    read: table[at + 2] as u32,
                })
            });
        }
        if next == 0 {
            return None;
        }
        at += next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_is_found_among_the_processes_and_threads() {
        let process = |next: u64, id: u64, threads: &[(u64, u32, u32)]| {
            let mut entry = vec![0u64; 32];
            entry[0] = next | (threads.len() as u64) << 32;
            entry[2] = 5 << 32 | (id * 100);
            entry[10] = id;
            for (thread, state, reason) in threads {
                let mut one = [0u64; 10];
                one[6] = *thread;
                one[8] = u64::from(*state) << 32 | 77;
                one[9] = u64::from(*reason);
                entry.extend(one);
            }
            entry
        };
        let mut table = process(42 * 8, 4, &[(11, 5, 37)]);
        table.extend(process(0, 9, &[(11, 2, 0), (12, 5, 9), (13, 1, 0)]));
        let looked = |doing, read| Some(Look { doing, read });
        assert_eq!(find(&table, 9, 11), looked(Doing::Running, 900));
        assert_eq!(find(&table, 9, 12), looked(Doing::PageFromDisk, 900));
        assert_eq!(find(&table, 9, 13), looked(Doing::NoProcessor, 900));
        assert_eq!(find(&table, 4, 11), looked(Doing::Lock, 400));
        assert_eq!(find(&table, 9, 14), None);
        assert_eq!(find(&table, 5, 11), None);
        assert_eq!(find(&table[..50], 9, 12), None);
    }

    #[test]
    fn the_system_says_what_a_thread_waits_for() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentThreadId() -> u32;
        }
        let held = std::sync::Mutex::new(());
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let guard = held.lock().unwrap();
            let held = &held;
            scope.spawn(move || {
                // SAFETY: takes nothing and cannot fail.
                send.send(unsafe { GetCurrentThreadId() }).unwrap();
                drop(held.lock());
            });
            let thread = receive.recv().unwrap();
            let mut table = Vec::new();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let mut seen = None;
            while seen != Some(Doing::Lock) && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(5));
                seen = look(&mut table, thread).map(|look| look.doing);
            }
            drop(guard);
            assert_eq!(seen, Some(Doing::Lock));
        });
    }
}
