//! The running process list, read only.
//!
//! Serein (`vendor/serein/crates/platform/src/processes.rs`) runs `tasklist` and keeps only image names; this
//! reads the same table through Toolhelp and asks each process for its full image path (`QueryFullProcessImageNameW`
//! with limited-information access), so `obs/obs.exe` style entries and the registered games page's path hover can
//! work. The scan that comes back every few seconds reads the table with `NtQuerySystemInformation`, which also says
//! when each process started, and asks only the processes it does not know yet ([`ProcessList`]). Processes that refuse the query keep their image name. Yapfast has no process scanner.

use std::collections::{HashMap, HashSet};

/// Bounds the work and memory a hostile process table can force (the bound Serein uses).
pub const MAX_PROCESSES: usize = 4096;

/// One running process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    /// Immediate parent process id (`th32ParentProcessID` on Windows, `PPid` on Linux), or 0 if unknown.
    pub parent_pid: u32,
    /// The image file name, `game.exe`.
    pub name: String,
    /// The full image path as the system reports it, or the file name when the query is refused.
    pub path: String,
    /// Process command line when readable (used to disambiguate detectable entries that specify `arguments`).
    pub cmdline: Option<String>,
    /// Whether the process runs elevated (admin privileges) on Windows (module 119191 / 397369).
    pub elevated: bool,
}

/// Builds root-to-self process ancestor chains (`pidPath`, modules 253400 and 596339) from a process table.
/// Stops at cycles, self-parents, or missing ancestors, with a bounded depth.
pub fn build_pid_paths(processes: &[Process]) -> HashMap<u32, Vec<u32>> {
    const MAX_DEPTH: usize = 64;
    let parents: HashMap<u32, u32> = processes
        .iter()
        .map(|process| (process.pid, process.parent_pid))
        .collect();
    let mut paths = HashMap::with_capacity(processes.len());
    for process in processes {
        let mut chain = Vec::with_capacity(4);
        let mut cursor = process.pid;
        for _ in 0..MAX_DEPTH {
            if cursor == 0 || chain.contains(&cursor) {
                break;
            }
            chain.push(cursor);
            let Some(&parent) = parents.get(&cursor) else {
                break;
            };
            if parent == 0 || parent == cursor {
                break;
            }
            if !parents.contains_key(&parent) {
                chain.push(parent);
                break;
            }
            cursor = parent;
        }
        chain.reverse();
        paths.insert(process.pid, chain);
    }
    paths
}

/// Pure snapshot of one top-level window used to decide whether a process owns a window and which window is its main one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowCandidate {
    pub hwnd: u64,
    pub pid: u32,
    pub title_non_empty: bool,
    pub area: i64,
    pub visible: bool,
    pub iconic: bool,
    pub cloaked: bool,
    pub owned: bool,
    pub tool_window: bool,
    pub system_helper_class: bool,
    /// A console of the process (its log): it stands for the process only when there is no other window.
    pub console: bool,
}

/// The class of the window Windows gives a console program, or a program that opened a console for its log.
pub fn is_console_class(class: &str) -> bool {
    class == "ConsoleWindowClass"
}

/// Window classes created by Windows infrastructure (IME, GDI+, OLE) rather than an application's own surface.
pub fn is_system_helper_class(class: &str) -> bool {
    matches!(
        class,
        "IME"
            | "MSCTFIME UI"
            | "GDI+ Hook Window Class"
            | "CicMarshalWndClass"
            | "OleMainThreadWndClass"
            | "tooltips_class32"
    )
}

/// Whether `candidate` counts as a real top-level application window in `windowed_programs`.
/// Keeps minimized (`IsIconic`) and DWM-cloaked titled windows so Alt-Tabbed exclusive-fullscreen games
/// do not vanish from running game detection.
pub fn is_windowed_process_candidate(candidate: &WindowCandidate) -> bool {
    if candidate.pid == 0
        || candidate.owned
        || candidate.tool_window
        || candidate.system_helper_class
    {
        return false;
    }
    if !candidate.visible {
        return false;
    }
    if candidate.iconic || candidate.cloaked {
        return candidate.title_non_empty;
    }
    candidate.area >= 64 * 64 && (candidate.title_non_empty || candidate.area >= 320 * 200)
}

/// Picks the best top-level window for a known game `pid` from `candidates`.
/// Prefers visible uncloaked windows (titled and largest first), then minimized or DWM-cloaked titled windows,
/// then hidden (`SW_HIDE`) titled non-helper windows so an Alt-Tabbed exclusive-fullscreen game stays resolvable.
/// A console comes last: a minimized game with an open log window is still the game.
pub fn select_main_window(pid: u32, candidates: &[WindowCandidate]) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    let rank = |candidate: &WindowCandidate| -> Option<(u8, bool, i64)> {
        if candidate.pid != pid
            || candidate.hwnd == 0
            || candidate.owned
            || candidate.tool_window
            || candidate.system_helper_class
        {
            return None;
        }
        if candidate.console {
            return candidate
                .visible
                .then_some((0, candidate.title_non_empty, candidate.area));
        }
        if candidate.visible && !candidate.cloaked && !candidate.iconic {
            if candidate.area >= 64 * 64 {
                return Some((3, candidate.title_non_empty, candidate.area));
            }
            if candidate.title_non_empty {
                return Some((2, true, candidate.area.max(1)));
            }
            return None;
        }
        if candidate.visible && (candidate.iconic || candidate.cloaked) && candidate.title_non_empty
        {
            return Some((2, true, candidate.area.max(1)));
        }
        if !candidate.visible && candidate.title_non_empty {
            return Some((1, true, candidate.area.max(1)));
        }
        None
    };
    candidates
        .iter()
        .filter_map(|candidate| rank(candidate).map(|score| (score, candidate.hwnd)))
        .max_by_key(|(score, _)| *score)
        .map(|(_, hwnd)| hwnd)
}

/// Every process this user may see.
pub fn running_processes() -> std::io::Result<Vec<Process>> {
    native::running_processes()
}

/// The process list of a scan that comes back every few seconds. Opening every process and asking for its path is most
/// of what a list costs, and a process keeps its answers: they are kept with it. A process asked in its first ten
/// seconds is asked again by the next scan, and every other one is asked again each sixth scan.
#[derive(Default)]
pub struct ProcessList {
    list: Vec<Process>,
    /// When each process of `list` started, and whether it was older than [`SETTLED`] when it was asked.
    #[cfg(windows)]
    known: Vec<(u64, bool)>,
    #[cfg(windows)]
    round: u32,
}

/// Ten seconds in the units of `native::Row::created`.
#[cfg(windows)]
const SETTLED: u64 = 10 * 10_000_000;
#[cfg(windows)]
const ROUNDS: u32 = 6;

impl ProcessList {
    /// The processes running now, in the order [`running_processes`] gives them.
    pub fn refresh(&mut self) -> std::io::Result<&[Process]> {
        #[cfg(windows)]
        if let Some(rows) = native::table() {
            self.take(rows, native::table_now());
            return Ok(&self.list);
        }
        #[cfg(windows)]
        self.known.clear();
        self.list = running_processes()?;
        Ok(&self.list)
    }

    #[cfg(windows)]
    fn take(&mut self, rows: Vec<native::Row>, now: u64) {
        self.round = (self.round + 1) % ROUNDS;
        let mut before: HashMap<u32, (Process, u64)> = std::mem::take(&mut self.list)
            .into_iter()
            .zip(self.known.drain(..))
            .filter(|(_, (_, settled))| *settled)
            .map(|(process, (created, _))| (process.pid, (process, created)))
            .collect();
        let mut drives = native::Drives::default();
        for row in rows
            .into_iter()
            .filter(|row| row.pid != 0 && !row.name.is_empty())
            .take(MAX_PROCESSES)
        {
            // Process ids are multiples of four.
            let due = row.pid / 4 % ROUNDS == self.round;
            let kept = before.remove(&row.pid).filter(|(process, created)| {
                !due && *created == row.created && process.name == row.name
            });
            let (process, settled) = match kept {
                Some((process, _)) => (process, true),
                None => (
                    native::read(row.pid, row.parent_pid, row.name, &mut drives),
                    now.saturating_sub(row.created) > SETTLED,
                ),
            };
            self.list.push(process);
            self.known.push((row.created, settled));
        }
    }
}

/// The process ids that own a visible, titled, unowned top-level window (what the registered games page offers for
/// "Add it!": the official candidate games are processes with a window), and the first such window's title of each.
pub fn windowed_programs() -> (HashSet<u32>, HashMap<u32, String>) {
    native::windowed_programs()
}

/// The process that owns the foreground window, when there is one: the game being played.
pub fn foreground_pid() -> Option<u32> {
    native::foreground_pid()
}

/// Whether the foreground window covers its whole screen and has no title bar: a game in fullscreen or borderless.
pub fn foreground_fills_screen() -> bool {
    native::foreground_fills_screen()
}

/// The window a process draws its picture in: its largest visible, titled, unowned top-level window (`windowHandle` of
/// the official client's visible game), as a handle value. `None` when the process has no such window.
pub fn main_window(pid: u32) -> Option<u64> {
    native::main_window(pid)
}

/// The window a share of `pid` that shows `shared` goes on with: the same one while it is open (minimized too), else
/// the process's main window. A process can have a second window, such as a log.
pub fn window_to_follow(pid: u32, shared: Option<u64>) -> Option<u64> {
    // Quartz looks up the exact live window, including minimized windows and other Spaces.
    let shared = shared.filter(|hwnd| native::window_pid(*hwnd) == Some(pid));
    #[cfg(not(target_os = "macos"))]
    let shared = shared.filter(|hwnd| native::window_shown(*hwnd));
    shared.or_else(|| native::main_window(pid))
}

/// The process id that owns `hwnd`, when readable.
pub fn window_pid(hwnd: u64) -> Option<u32> {
    native::window_pid(hwnd)
}

/// How long ago `pid` started, when readable.
pub fn process_age(pid: u32) -> Option<std::time::Duration> {
    native::process_age(pid)
}

/// Whether `pid` is elevated (running with administrator privileges) on Windows.
pub fn is_process_elevated(pid: u32) -> bool {
    native::is_process_elevated(pid)
}

/// Whether this process itself runs elevated on Windows.
pub fn is_current_process_elevated() -> bool {
    native::is_current_process_elevated()
}

/// Steam App IDs currently running on Windows according to Valve's registry state.
pub fn steam_running_app_ids() -> Vec<u32> {
    native::steam_running_app_ids()
}

#[cfg(windows)]
mod native {
    use super::{MAX_PROCESSES, Process};
    use std::collections::{HashMap, HashSet};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GW_OWNER, GetForegroundWindow, GetWindow, GetWindowRect, GetWindowTextLengthW,
        GetWindowThreadProcessId, IsWindowVisible,
    };

    fn wide(buffer: &[u16]) -> String {
        let end = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..end])
    }

    fn query_token_elevated(handle: HANDLE) -> Option<bool> {
        use windows_sys::Win32::Security::{
            GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
        };
        use windows_sys::Win32::System::Threading::OpenProcessToken;
        unsafe {
            let mut token: HANDLE = std::ptr::null_mut();
            if OpenProcessToken(handle, TOKEN_QUERY, &mut token) == 0 || token.is_null() {
                return None;
            }
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut len: u32 = 0;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            );
            CloseHandle(token);
            (ok != 0).then_some(elevation.TokenIsElevated != 0)
        }
    }

    pub fn is_current_process_elevated() -> bool {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        static SELF_ELEVATED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *SELF_ELEVATED.get_or_init(|| {
            // SAFETY: pseudo-handle for current process, never closed.
            let handle = unsafe { GetCurrentProcess() };
            query_token_elevated(handle).unwrap_or(false)
        })
    }

    pub fn is_process_elevated(pid: u32) -> bool {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError};
        // SAFETY: read-only handle queried and closed immediately.
        unsafe {
            let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return GetLastError() == ERROR_ACCESS_DENIED && !is_current_process_elevated();
            }
            let result = opened_elevated(handle);
            CloseHandle(handle);
            result
        }
    }

    /// Whether the process behind an open handle is elevated; one that refuses to say counts as elevated.
    fn opened_elevated(handle: HANDLE) -> bool {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError};
        query_token_elevated(handle).unwrap_or_else(|| {
            // SAFETY: reads the calling thread's last error.
            unsafe { GetLastError() == ERROR_ACCESS_DENIED && !is_current_process_elevated() }
        })
    }

    /// The drive letters and the device each stands for, asked for once for a whole process list.
    #[derive(Default)]
    pub struct Drives(Option<Vec<(char, String)>>);

    impl Drives {
        fn path(&mut self, nt_path: &str) -> String {
            let drives = self.0.get_or_insert_with(|| {
                use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
                (b'A'..=b'Z')
                    .filter_map(|letter| {
                        let drive = [u16::from(letter), u16::from(b':'), 0];
                        let mut target = [0u16; 260];
                        // SAFETY: null-terminated 3-char drive device string and writable 260-u16 buffer.
                        let len = unsafe {
                            QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), target.len() as u32)
                        };
                        let device = wide(&target[..(len as usize).min(target.len())]);
                        (!device.is_empty()).then_some((letter as char, device))
                    })
                    .collect()
            });
            drives
                .iter()
                .find_map(|(letter, device)| {
                    let rest = nt_path.strip_prefix(device.as_str())?;
                    // `HarddiskVolume1` is also how `HarddiskVolume12` begins.
                    rest.starts_with('\\').then(|| format!("{letter}:{rest}"))
                })
                .unwrap_or_else(|| nt_path.to_owned())
        }
    }

    type NtQuerySystemInformationFn =
        unsafe extern "system" fn(u32, *mut core::ffi::c_void, u32, *mut u32) -> i32;

    fn system_query() -> Option<NtQuerySystemInformationFn> {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        static FN: std::sync::OnceLock<Option<NtQuerySystemInformationFn>> =
            std::sync::OnceLock::new();
        *FN.get_or_init(|| {
            // SAFETY: querying ntdll export address by null-terminated ANSI name.
            unsafe {
                let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
                let module = GetModuleHandleW(name.as_ptr());
                if module.is_null() {
                    return None;
                }
                let proc = GetProcAddress(module, c"NtQuerySystemInformation".as_ptr().cast());
                proc.map(|p| std::mem::transmute::<_, NtQuerySystemInformationFn>(p))
            }
        })
    }

    /// One line of the system's process table.
    pub struct Row {
        pub pid: u32,
        pub parent_pid: u32,
        /// When it started, in 100 ns since 1601: with the pid, what tells it from every other process.
        pub created: u64,
        pub name: String,
    }

    /// The whole process table in one call, without opening a process.
    pub fn table() -> Option<Vec<Row>> {
        const SYSTEM_PROCESS_INFORMATION: u32 = 5;
        const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
        // `rows` reads the entries of a 64-bit system.
        let query = system_query().filter(|_| cfg!(target_pointer_width = "64"))?;
        let mut storage = vec![0_u64; 128 << 10];
        for _ in 0..4 {
            let size = std::mem::size_of_val(storage.as_slice());
            let mut needed = 0;
            // SAFETY: the buffer is writable, 8-byte aligned and `size` bytes long.
            let status = unsafe {
                query(
                    SYSTEM_PROCESS_INFORMATION,
                    storage.as_mut_ptr().cast(),
                    u32::try_from(size).ok()?,
                    &mut needed,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                // Room for the threads that start until the next try.
                storage = vec![0; (size.max(needed as usize) + (256 << 10)) / 8];
                continue;
            }
            return (status >= 0).then(|| rows(&storage)).flatten();
        }
        None
    }

    /// The entries of a `SYSTEM_PROCESS_INFORMATION` chain; `None` when it does not hold together.
    pub fn rows(storage: &[u64]) -> Option<Vec<Row>> {
        let word = |at: usize| storage.get(at / 8).copied().filter(|_| at.is_multiple_of(8));
        let end = std::mem::size_of_val(storage);
        let start = storage.as_ptr() as usize;
        let mut found = Vec::new();
        let mut at = 0_usize;
        loop {
            // `NextEntryOffset`, `CreateTime`, `ImageName` (length, buffer), `UniqueProcessId`, `InheritedFrom...`.
            let next = word(at)? as u32 as usize;
            let created = word(at + 32)?;
            let length = usize::from(word(at + 56)? as u16) / 2;
            let buffer = word(at + 64)? as usize;
            let pid = word(at + 80)? as u32;
            let parent_pid = word(at + 88)? as u32;
            if length > 0 {
                let from = buffer.checked_sub(start).filter(|from| from.is_multiple_of(2))? / 2;
                let units: Vec<u16> = (from..from + length)
                    .map(|unit| Some((storage.get(unit / 4)? >> (unit % 4 * 16)) as u16))
                    .collect::<Option<_>>()?;
                found.push(Row {
                    pid,
                    parent_pid,
                    created,
                    name: wide(&units),
                });
            }
            if next == 0 {
                return Some(found);
            }
            at = at.checked_add(next).filter(|at| *at < end)?;
        }
    }

    /// The time on the clock `Row::created` is read from.
    pub fn table_now() -> u64 {
        const TO_1601: u64 = 11_644_473_600 * 10_000_000;
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        TO_1601 + (since.as_nanos() / 100) as u64
    }

    /// Asks a process for everything the table does not say.
    pub fn read(pid: u32, parent_pid: u32, name: String, drives: &mut Drives) -> Process {
        let (path, cmdline, elevated) = inspect(pid, drives);
        Process {
            pid,
            parent_pid,
            path: path.unwrap_or_else(|| name.clone()),
            name,
            cmdline,
            elevated,
        }
    }

    fn nt_process_image_path(pid: u32, drives: &mut Drives) -> Option<String> {
        #[repr(C)]
        struct UnicodeString {
            length: u16,
            maximum_length: u16,
            buffer: *mut u16,
        }
        #[repr(C)]
        struct SystemProcessIdInformation {
            process_id: usize,
            image_name: UnicodeString,
        }
        let query = system_query()?;
        let mut buffer = [0u16; 1024];
        let mut info = SystemProcessIdInformation {
            process_id: pid as usize,
            image_name: UnicodeString {
                length: 0,
                maximum_length: (buffer.len() * std::mem::size_of::<u16>()) as u16,
                buffer: buffer.as_mut_ptr(),
            },
        };
        const SYSTEM_PROCESS_ID_INFORMATION: u32 = 88;
        // SAFETY: valid initialized SystemProcessIdInformation pointing into stack buffer.
        let status = unsafe {
            query(
                SYSTEM_PROCESS_ID_INFORMATION,
                (&mut info as *mut SystemProcessIdInformation).cast(),
                std::mem::size_of::<SystemProcessIdInformation>() as u32,
                std::ptr::null_mut(),
            )
        };
        if status < 0 || info.image_name.length == 0 {
            return None;
        }
        let units = (usize::from(info.image_name.length) / 2).min(buffer.len());
        let raw = String::from_utf16_lossy(&buffer[..units]);
        Some(drives.path(&raw))
    }

    fn process_command_line(handle: HANDLE) -> Option<String> {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        #[repr(C)]
        struct UnicodeString {
            length: u16,
            maximum_length: u16,
            buffer: *mut u16,
        }
        type NtQueryInformationProcessFn = unsafe extern "system" fn(
            HANDLE,
            u32,
            *mut core::ffi::c_void,
            u32,
            *mut u32,
        ) -> i32;
        static FN: std::sync::OnceLock<Option<NtQueryInformationProcessFn>> =
            std::sync::OnceLock::new();
        let query = (*FN.get_or_init(|| {
            // SAFETY: querying ntdll export address by null-terminated ANSI name.
            unsafe {
                let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
                let module = GetModuleHandleW(name.as_ptr());
                if module.is_null() {
                    return None;
                }
                let proc = GetProcAddress(module, c"NtQueryInformationProcess".as_ptr().cast());
                proc.map(|p| std::mem::transmute::<_, NtQueryInformationProcessFn>(p))
            }
        }))?;
        const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
        let mut storage = [0u64; 512];
        let mut ret_len: u32 = 0;
        // SAFETY: valid open process handle and 8-byte aligned buffer >= sizeof(UNICODE_STRING).
        let status = unsafe {
            query(
                handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                storage.as_mut_ptr().cast(),
                (storage.len() * std::mem::size_of::<u64>()) as u32,
                &mut ret_len,
            )
        };
        if status < 0 {
            return None;
        }
        // SAFETY: NtQueryInformationProcess(ProcessCommandLineInformation) writes UNICODE_STRING at start of buffer.
        let header = unsafe { &*(storage.as_ptr().cast::<UnicodeString>()) };
        let byte_len = usize::from(header.length);
        if byte_len < std::mem::size_of::<u16>() || header.buffer.is_null() {
            return None;
        }
        let storage_start = storage.as_ptr() as usize;
        let storage_end = storage_start + std::mem::size_of_val(&storage);
        let buf_addr = header.buffer as usize;
        let buf_end = buf_addr.checked_add(byte_len)?;
        if buf_addr < storage_start
            || buf_end > storage_end
            || !buf_addr.is_multiple_of(std::mem::align_of::<u16>())
        {
            return None;
        }
        let units = byte_len / std::mem::size_of::<u16>();
        // SAFETY: verified above that `header.buffer` points within `storage`, is u16-aligned, and fits `units`.
        let slice = unsafe { std::slice::from_raw_parts(header.buffer, units) };
        Some(String::from_utf16_lossy(slice))
    }

    /// The image path, the command line and whether the process is elevated, all from one handle.
    fn inspect(pid: u32, drives: &mut Drives) -> (Option<String>, Option<String>, bool) {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, GetLastError};
        // SAFETY: the handle is checked, used for queries and closed immediately.
        let (direct, cmdline, elevated) = unsafe {
            let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                let refused = GetLastError() == ERROR_ACCESS_DENIED;
                (None, None, refused && !is_current_process_elevated())
            } else {
                let mut buffer = [0u16; 1024];
                let mut length = buffer.len() as u32;
                let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length);
                let path = (ok != 0 && length > 0).then(|| wide(&buffer[..length as usize]));
                let cmdline = process_command_line(handle);
                let elevated = opened_elevated(handle);
                CloseHandle(handle);
                (path, cmdline, elevated)
            }
        };
        let path = direct.or_else(|| nt_process_image_path(pid, drives));
        (path, cmdline, elevated)
    }

    pub fn running_processes() -> std::io::Result<Vec<Process>> {
        // SAFETY: the snapshot handle is checked and closed; the entry is initialised with its size as the API asks.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut out = Vec::new();
            let mut drives = Drives::default();
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more && out.len() < MAX_PROCESSES {
                let name = wide(&entry.szExeFile);
                let pid = entry.th32ProcessID;
                if pid != 0 && !name.is_empty() {
                    out.push(read(pid, entry.th32ParentProcessID, name, &mut drives));
                }
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
            Ok(out)
        }
    }

    /// Inspects one top-level window into a [`super::WindowCandidate`].
    unsafe fn inspect_window(window: *mut core::ffi::c_void) -> Option<super::WindowCandidate> {
        use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GWL_EXSTYLE, GetClassNameW, GetWindowLongW, IsIconic, WS_EX_APPWINDOW,
            WS_EX_TOOLWINDOW,
        };
        // SAFETY: caller passes a valid window handle enumerated by `EnumWindows`.
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(window, &mut pid);
            if pid == 0 {
                return None;
            }
            let visible = IsWindowVisible(window) != 0;
            let owned = !GetWindow(window, GW_OWNER).is_null();
            let ex_style = GetWindowLongW(window, GWL_EXSTYLE) as u32;
            let tool_window = (ex_style & WS_EX_TOOLWINDOW) != 0 && (ex_style & WS_EX_APPWINDOW) == 0;
            let mut cloaked = 0u32;
            let cloaked = DwmGetWindowAttribute(
                window,
                DWMWA_CLOAKED as u32,
                (&mut cloaked as *mut u32).cast(),
                core::mem::size_of::<u32>() as u32,
            ) == 0
                && cloaked != 0;
            let iconic = IsIconic(window) != 0;
            let title_non_empty = GetWindowTextLengthW(window) > 0;
            let mut class_buf = [0u16; 128];
            let class_len = GetClassNameW(window, class_buf.as_mut_ptr(), class_buf.len() as i32);
            let class = if class_len > 0 {
                wide(&class_buf[..class_len as usize])
            } else {
                String::new()
            };
            let area = if iconic {
                1
            } else {
                let mut rect: RECT = std::mem::zeroed();
                if GetWindowRect(window, &mut rect) != 0 {
                    let width = i64::from(rect.right - rect.left).max(0);
                    let height = i64::from(rect.bottom - rect.top).max(0);
                    if width >= 64 && height >= 64 {
                        width * height
                    } else {
                        0
                    }
                } else {
                    0
                }
            };
            Some(super::WindowCandidate {
                hwnd: window as usize as u64,
                pid,
                title_non_empty,
                area,
                visible,
                iconic,
                cloaked,
                owned,
                tool_window,
                system_helper_class: super::is_system_helper_class(&class),
                console: super::is_console_class(&class),
            })
        }
    }

    struct Search {
        pid: u32,
        candidates: Vec<super::WindowCandidate>,
    }

    unsafe extern "system" fn each_candidate(window: *mut core::ffi::c_void, param: isize) -> i32 {
        // SAFETY: `param` is the address of the `Search` that `main_window` passes to `EnumWindows` below.
        unsafe {
            let search = &mut *(param as *mut Search);
            let mut pid = 0u32;
            GetWindowThreadProcessId(window, &mut pid);
            if pid != search.pid {
                return 1;
            }
            if let Some(candidate) = inspect_window(window) {
                search.candidates.push(candidate);
            }
        }
        1
    }

    pub fn main_window(pid: u32) -> Option<u64> {
        let mut search = Search {
            pid,
            candidates: Vec::new(),
        };
        // SAFETY: the callback only touches `search`, which outlives the call.
        unsafe {
            EnumWindows(Some(each_candidate), &mut search as *mut Search as isize);
        }
        super::select_main_window(pid, &search.candidates)
    }

    pub fn window_shown(hwnd: u64) -> bool {
        // SAFETY: read-only query; a stale handle answers no.
        unsafe { IsWindowVisible(hwnd as usize as *mut core::ffi::c_void) != 0 }
    }

    pub fn window_pid(hwnd: u64) -> Option<u32> {
        if hwnd == 0 {
            return None;
        }
        let mut pid = 0u32;
        // SAFETY: read-only query; stale or invalid handles leave `pid` at 0.
        unsafe { GetWindowThreadProcessId(hwnd as usize as *mut core::ffi::c_void, &mut pid) };
        (pid != 0).then_some(pid)
    }

    pub fn foreground_pid() -> Option<u32> {
        // SAFETY: both calls only read window state.
        unsafe {
            let window = GetForegroundWindow();
            if window.is_null() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(window, &mut pid);
            (pid != 0).then_some(pid)
        }
    }

    pub fn foreground_fills_screen() -> bool {
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetWindowLongW, WS_CAPTION};
        // SAFETY: plain queries into zeroed structs of the sizes given.
        unsafe {
            let window = GetForegroundWindow();
            let mut rect: RECT = std::mem::zeroed();
            if window.is_null() || GetWindowRect(window, &mut rect) == 0 {
                return false;
            }
            let mut monitor: MONITORINFO = std::mem::zeroed();
            monitor.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut monitor) == 0 {
                return false;
            }
            let screen = monitor.rcMonitor;
            GetWindowLongW(window, GWL_STYLE) as u32 & WS_CAPTION != WS_CAPTION
                && rect.left <= screen.left
                && rect.top <= screen.top
                && rect.right >= screen.right
                && rect.bottom >= screen.bottom
        }
    }

    /// How long the process has been running, from `GetProcessTimes` (`None` if access is denied).
    pub fn process_age(pid: u32) -> Option<std::time::Duration> {
        use std::mem::zeroed;
        use std::time::{Duration, SystemTime, UNIX_EPOCH};
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::GetProcessTimes;

        // SAFETY: `handle` is checked, used only for `GetProcessTimes`, and closed before return.
        unsafe {
            let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut created: FILETIME = zeroed();
            let mut exited: FILETIME = zeroed();
            let mut kernel: FILETIME = zeroed();
            let mut user: FILETIME = zeroed();
            let ok = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
            CloseHandle(handle);
            if ok == 0 {
                return None;
            }
            let created_ticks =
                (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            let now_unix = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
            // Windows FILETIME epoch (1601-01-01) to Unix epoch (1970-01-01) in 100-ns intervals.
            const UNIX_EPOCH_IN_100NS: u64 = 116_444_736_000_000_000;
            let now_ticks = UNIX_EPOCH_IN_100NS
                .saturating_add(now_unix.as_secs().saturating_mul(10_000_000))
                .saturating_add(u64::from(now_unix.subsec_nanos() / 100));
            let age_100ns = now_ticks.saturating_sub(created_ticks);
            Some(Duration::from_nanos(age_100ns.saturating_mul(100)))
        }
    }

    fn reg_read_u32(hkey: windows_sys::Win32::System::Registry::HKEY, value_name: &[u16]) -> Option<u32> {
        use windows_sys::Win32::System::Registry::{REG_DWORD, RegQueryValueExW};
        let mut kind = 0u32;
        let mut data = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: valid open HKEY and aligned u32 output buffer.
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                value_name.as_ptr(),
                std::ptr::null(),
                &mut kind,
                (&mut data as *mut u32).cast(),
                &mut size,
            )
        };
        (status == 0 && kind == REG_DWORD && size == 4).then_some(data)
    }

    pub fn steam_running_app_ids() -> Vec<u32> {
        use windows_sys::Win32::System::Registry::{
            HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW,
        };
        let mut ids = Vec::new();
        // SAFETY: read-only HKCU Steam key opened and closed promptly.
        // Only read `RunningAppID` (reset by Steam to 0 when no game is running); per-app
        // `Apps\<id>\Running` flags are routinely left stuck at 1 after crashes or unclean exits.
        unsafe {
            let steam_subkey: Vec<u16> = "Software\\Valve\\Steam\0".encode_utf16().collect();
            let mut steam_key = std::ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                steam_subkey.as_ptr(),
                0,
                KEY_READ,
                &mut steam_key,
            ) == 0
            {
                let val_name: Vec<u16> = "RunningAppID\0".encode_utf16().collect();
                if let Some(app_id) = reg_read_u32(steam_key, &val_name)
                    && app_id != 0
                {
                    ids.push(app_id);
                }
                let _ = RegCloseKey(steam_key);
            }
        }
        ids
    }

    type Windowed = (HashSet<u32>, HashMap<u32, String>);

    unsafe extern "system" fn each_window(window: *mut core::ffi::c_void, param: isize) -> i32 {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
        // SAFETY: `param` is the address of the pair `windowed_programs` passes to `EnumWindows` below.
        unsafe {
            let (pids, titles) = &mut *(param as *mut Windowed);
            if let Some(candidate) = inspect_window(window)
                && super::is_windowed_process_candidate(&candidate)
            {
                pids.insert(candidate.pid);
                if candidate.title_non_empty {
                    let mut buf = [0u16; 256];
                    let len = GetWindowTextW(window, buf.as_mut_ptr(), buf.len() as i32);
                    if len > 0 {
                        let title = wide(&buf[..len as usize]);
                        if !title.trim().is_empty() {
                            titles.entry(candidate.pid).or_insert(title);
                        }
                    }
                }
            }
        }
        1
    }

    pub fn windowed_programs() -> Windowed {
        let mut found = Windowed::default();
        // SAFETY: the callback only touches the pair behind the pointer, which outlives the call.
        unsafe {
            EnumWindows(Some(each_window), (&mut found as *mut Windowed) as isize);
        }
        found
    }
}

/// Linux: the process table is `/proc`. A process's image is where its `exe` link points (a kernel thread or another
/// user's process has none readable, and keeps the short `comm` name); windows are the display server's, so the window
/// questions have no answer here.
#[cfg(target_os = "linux")]
mod native {
    use super::{MAX_PROCESSES, Process};
    use crate::linux;
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Every process, at most [`MAX_PROCESSES`].
    fn pids() -> std::io::Result<Vec<u32>> {
        Ok(std::fs::read_dir("/proc")?
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .take(MAX_PROCESSES)
            .collect())
    }

    /// The last part of a path of either system.
    fn file_name(path: &str) -> &str {
        path.rsplit(['/', '\\']).next().unwrap_or(path)
    }

    fn arguments_of(pid: u32) -> Vec<String> {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .map(|bytes| linux::arguments(&bytes))
            .unwrap_or_default()
    }

    fn parent_and_start(pid: u32) -> Option<(u32, u64)> {
        let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
        linux::parent_and_start(&String::from_utf8_lossy(&stat))
    }

    /// The path of the program `pid` runs, the one of Windows where Wine runs it. Only its name when the path is not
    /// told, as for a process of another user.
    fn program_of(pid: u32, arguments: &[String]) -> Option<String> {
        let path = match std::fs::read_link(format!("/proc/{pid}/exe")) {
            Ok(exe) => exe
                .to_string_lossy()
                .trim_end_matches(" (deleted)")
                .to_owned(),
            Err(_) => std::fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()?
                .trim_end()
                .to_owned(),
        };
        linux::windows_program(file_name(&path), arguments).or((!path.is_empty()).then_some(path))
    }

    pub fn running_processes() -> std::io::Result<Vec<Process>> {
        let mut found = Vec::new();
        for pid in pids()? {
            let arguments = arguments_of(pid);
            let Some(path) = program_of(pid, &arguments) else {
                continue;
            };
            found.push(Process {
                pid,
                parent_pid: parent_and_start(pid).map_or(0, |(parent, _)| parent),
                name: file_name(&path).to_owned(),
                path,
                cmdline: (!arguments.is_empty()).then(|| arguments.join(" ")),
                elevated: false,
            });
        }
        Ok(found)
    }

    /// What is known of a process: when it started, whether it draws, and when one that does not is asked again.
    struct Seen {
        start: u64,
        draws: bool,
        first: Instant,
        next: Instant,
    }

    /// The list of a process's mapped files is long. One that draws is asked once, one that does not after a while
    /// that grows with the time it has been known, up to two minutes.
    static SEEN: Mutex<Option<HashMap<u32, Seen>>> = Mutex::new(None);

    /// The programs of this user that draw ([`drawing_pids`]). No program is told the windows of another: the one title
    /// the lists need is Minecraft's ([`linux::java_title`]).
    pub fn windowed_programs() -> (HashSet<u32>, HashMap<u32, String>) {
        (drawing_pids(), java_titles())
    }

    /// The programs of this user that draw ([`linux::draws`]), without the desktop's own.
    fn drawing_pids() -> HashSet<u32> {
        let pids: HashSet<u32> = pids().unwrap_or_default().into_iter().collect();
        let mut seen = SEEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let seen = seen.get_or_insert_default();
        seen.retain(|pid, _| pids.contains(pid));
        let now = Instant::now();
        for pid in pids {
            if pid == std::process::id() {
                continue;
            }
            let Some((_, start)) = parent_and_start(pid) else {
                seen.remove(&pid);
                continue;
            };
            let known = seen.get(&pid).filter(|known| known.start == start);
            if known.is_some_and(|known| known.draws || now < known.next) {
                continue;
            }
            let first = known.map_or(now, |known| known.first);
            // The files of another user's process are not told.
            let draws = std::fs::read(format!("/proc/{pid}/maps"))
                .is_ok_and(|maps| linux::draws(&String::from_utf8_lossy(&maps)))
                && program_of(pid, &arguments_of(pid))
                    .is_some_and(|path| !linux::is_desktop_part(&path));
            seen.insert(
                pid,
                Seen {
                    start,
                    draws,
                    first,
                    next: now + (now - first).min(Duration::from_secs(120)),
                },
            );
        }
        seen.iter()
            .filter(|(_, known)| known.draws)
            .map(|(pid, _)| *pid)
            .collect()
    }

    pub fn foreground_pid() -> Option<u32> {
        None
    }

    pub fn foreground_fills_screen() -> bool {
        false
    }

    pub fn main_window(_pid: u32) -> Option<u64> {
        None
    }

    pub fn window_pid(_hwnd: u64) -> Option<u32> {
        None
    }

    pub fn window_shown(_hwnd: u64) -> bool {
        false
    }

    /// `/proc/<pid>` is made when the process starts.
    pub fn process_age(pid: u32) -> Option<std::time::Duration> {
        std::fs::metadata(format!("/proc/{pid}"))
            .and_then(|meta| meta.modified())
            .ok()?
            .elapsed()
            .ok()
    }

    pub fn is_process_elevated(_pid: u32) -> bool {
        false
    }

    pub fn is_current_process_elevated() -> bool {
        false
    }

    pub fn steam_running_app_ids() -> Vec<u32> {
        Vec::new()
    }

    fn java_titles() -> HashMap<u32, String> {
        pids()
            .unwrap_or_default()
            .into_iter()
            .filter(|pid| {
                std::fs::read_to_string(format!("/proc/{pid}/comm"))
                    .is_ok_and(|name| name.trim_end() == "java")
            })
            .filter_map(|pid| Some((pid, linux::java_title("java", &arguments_of(pid))?.to_owned())))
            .collect()
    }
}

#[cfg(target_os = "macos")]
#[path = "processes/macos.rs"]
mod native;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod native {
    use super::Process;
    use std::collections::{HashMap, HashSet};

    pub fn running_processes() -> std::io::Result<Vec<Process>> {
        Ok(Vec::new())
    }

    pub fn windowed_programs() -> (HashSet<u32>, HashMap<u32, String>) {
        Default::default()
    }

    pub fn foreground_pid() -> Option<u32> {
        None
    }

    pub fn foreground_fills_screen() -> bool {
        false
    }

    pub fn main_window(_pid: u32) -> Option<u64> {
        None
    }

    pub fn window_pid(_hwnd: u64) -> Option<u32> {
        None
    }

    pub fn window_shown(_hwnd: u64) -> bool {
        false
    }

    pub fn process_age(_pid: u32) -> Option<std::time::Duration> {
        None
    }

    pub fn is_process_elevated(_pid: u32) -> bool {
        false
    }

    pub fn is_current_process_elevated() -> bool {
        false
    }

    pub fn steam_running_app_ids() -> Vec<u32> {
        Vec::new()
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;

    /// The scanner finds this very test process by its pid, with a path that ends in its own image name.
    #[test]
    fn the_scanner_finds_its_own_process() {
        let list = running_processes().expect("the process table reads");
        let me = std::process::id();
        let mine = list
            .iter()
            .find(|process| process.pid == me)
            .expect("this process is listed");
        let exe = std::env::current_exe().unwrap();
        assert!(
            mine.path
                .to_lowercase()
                .ends_with(&exe.file_name().unwrap().to_string_lossy().to_lowercase())
        );
        assert!(list.len() <= MAX_PROCESSES);
    }

    /// The list asks for everything over one handle and gives what a handle for each question gives.
    #[cfg(windows)]
    #[test]
    fn the_list_knows_who_is_elevated() {
        let list = running_processes().unwrap();
        let different = list
            .iter()
            .filter(|process| process.elevated != is_process_elevated(process.pid))
            .count();
        // A process may end between the two.
        assert!(different <= list.len() / 20, "{different} of {}", list.len());
    }

    /// A list that keeps what it knows says what a list asked anew says, scan after scan.
    #[cfg(windows)]
    #[test]
    fn a_kept_list_is_the_list_asked_anew() {
        let mut kept = ProcessList::default();
        let mut best = usize::MAX;
        for _ in 0..8 {
            let kept = kept.refresh().unwrap().to_vec();
            let anew = running_processes().unwrap();
            let me = |list: &[Process]| {
                let me = std::process::id();
                list.iter().find(|process| process.pid == me).cloned()
            };
            assert_eq!(me(&kept), me(&anew));
            // Processes start and end between the two: the quietest round is the one that counts.
            let missing = |from: &[Process], of: &[Process]| {
                from.iter().filter(|process| !of.contains(process)).count()
            };
            best = best.min(missing(&kept, &anew) + missing(&anew, &kept));
            let order: Vec<u32> = anew.iter().map(|process| process.pid).collect();
            let common: Vec<u32> = kept
                .iter()
                .map(|process| process.pid)
                .filter(|pid| order.contains(pid))
                .collect();
            let mut at = 0;
            for pid in &common {
                at += order[at..].iter().position(|known| known == pid).expect("the same order");
            }
        }
        assert!(best <= 2, "{best}");
    }

    /// Another process under a pid that was seen before is asked for itself, and so is a young one.
    #[cfg(windows)]
    #[test]
    fn a_pid_that_comes_back_is_another_process() {
        let me = std::process::id();
        let row = |created: u64, name: &str| native::Row {
            pid: me,
            parent_pid: 1,
            created,
            name: name.to_owned(),
        };
        let mut list = ProcessList::default();
        let now = 100 * SETTLED;
        list.take(vec![row(5, "a.exe")], now);
        assert_eq!(list.known, [(5, true)]);
        list.list[0].path = "kept".to_owned();
        let due = me / 4 % ROUNDS;
        for _ in 0..ROUNDS {
            list.take(vec![row(5, "a.exe")], now);
            assert_eq!(list.list[0].path == "kept", list.round != due);
            list.list[0].path = "kept".to_owned();
        }
        list.take(vec![row(6, "a.exe")], now);
        assert_ne!(list.list[0].path, "kept");
        list.list[0].path = "kept".to_owned();
        list.take(vec![row(6, "b.exe")], now);
        assert_ne!(list.list[0].path, "kept");
        assert_eq!(list.list[0].name, "b.exe");
        list.take(vec![row(now - 5, "b.exe")], now);
        assert_eq!(list.known, [(now - 5, false)]);
        list.take(Vec::new(), now);
        assert!(list.list.is_empty() && list.known.is_empty());
    }

    /// A table that points outside itself, or ends early, is no table.
    #[cfg(windows)]
    #[test]
    fn a_damaged_process_table_is_refused() {
        let mut storage = vec![0_u64; 64];
        let start = storage.as_ptr() as u64;
        storage[0] = 128;
        storage[4] = 77;
        storage[7] = 10;
        storage[8] = start + 96;
        storage[10] = 4;
        storage[12] = u64::from_le_bytes([b'a', 0, b'.', 0, b'e', 0, b'x', 0]);
        storage[13] = u64::from(b'e');
        let read = |storage: &[u64]| {
            native::rows(storage).map(|rows| {
                rows.into_iter()
                    .map(|row| (row.pid, row.created, row.name))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(read(&storage), Some(vec![(4, 77, "a.exe".to_owned())]));
        assert_eq!(read(&[]), None);
        assert_eq!(read(&storage[..11]), None);
        for (at, bad) in [(0, 1 << 30), (0, 505), (8, start - 2), (8, start + 97), (8, start + 508)] {
            let good = std::mem::replace(&mut storage[at], bad);
            assert_eq!(read(&storage), None, "{at} {bad}");
            storage[at] = good;
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_titled_program_has_a_window() {
        let (pids, titles) = windowed_programs();
        assert!(titles.keys().all(|pid| pids.contains(pid)));
        assert!(titles.values().all(|title| !title.trim().is_empty()));
    }

    #[test]
    fn process_age_reads_current_process() {
        assert!(super::process_age(std::process::id()).is_some());
    }

    #[test]
    fn pid_paths_link_launcher_and_game_under_shared_parent_and_break_cycles() {
        let make = |pid: u32, parent_pid: u32, name: &str| Process {
            pid,
            parent_pid,
            name: name.into(),
            path: name.into(),
            cmdline: None,
            elevated: false,
        };
        let processes = vec![
            make(100, 1, "RiotClientServices.exe"),
            make(500, 100, "LeagueClient.exe"),
            make(7892, 500, "LeagueClientUx.exe"),
            make(6328, 500, "League of Legends.exe"),
            // Synthetic cycle must terminate cleanly.
            make(901, 902, "loop_a.exe"),
            make(902, 901, "loop_b.exe"),
        ];
        let paths = build_pid_paths(&processes);
        assert_eq!(paths[&7892], vec![1, 100, 500, 7892]);
        assert_eq!(paths[&6328], vec![1, 100, 500, 6328]);
        assert!(paths[&901].ends_with(&[901]));
        assert!(paths[&902].ends_with(&[902]));
    }

    #[test]
    fn main_window_resolves_minimized_cloaked_and_hidden_fullscreen_games() {
        let base = WindowCandidate {
            hwnd: 0x220578,
            pid: 6328,
            title_non_empty: true,
            area: 0,
            visible: true,
            iconic: false,
            cloaked: false,
            owned: false,
            tool_window: false,
            system_helper_class: false,
            console: false,
        };
        // Minimized titled window counts as windowed and resolves.
        let iconic = WindowCandidate {
            iconic: true,
            ..base.clone()
        };
        assert!(is_windowed_process_candidate(&iconic));
        assert_eq!(select_main_window(6328, &[iconic]), Some(0x220578));

        // DWM-cloaked titled window (Alt-Tabbed exclusive fullscreen) counts as windowed and resolves.
        let cloaked = WindowCandidate {
            cloaked: true,
            ..base.clone()
        };
        assert!(is_windowed_process_candidate(&cloaked));
        assert_eq!(select_main_window(6328, &[cloaked]), Some(0x220578));

        // Hidden titled window (SW_HIDE on focus loss) still resolves for a known game PID,
        // while IME / GDI+ helper windows are ignored.
        let hidden_game = WindowCandidate {
            visible: false,
            ..base.clone()
        };
        let ime_helper = WindowCandidate {
            hwnd: 0x9999,
            visible: false,
            system_helper_class: true,
            ..base.clone()
        };
        assert!(!is_windowed_process_candidate(&hidden_game));
        assert_eq!(
            select_main_window(6328, &[ime_helper, hidden_game.clone()]),
            Some(0x220578)
        );

        // Visible uncloaked large window beats hidden/minimized ones.
        let visible_big = WindowCandidate {
            hwnd: 0x3333,
            area: 1920 * 1080,
            visible: true,
            ..base
        };
        assert_eq!(
            select_main_window(6328, &[hidden_game, visible_big]),
            Some(0x3333)
        );
    }

    #[test]
    fn a_console_never_stands_for_a_game_that_has_a_window() {
        let console = WindowCandidate {
            hwnd: 0x10,
            pid: 7,
            title_non_empty: true,
            area: 1100 * 600,
            visible: true,
            iconic: false,
            cloaked: false,
            owned: false,
            tool_window: false,
            system_helper_class: false,
            console: is_console_class("ConsoleWindowClass"),
        };
        let game = WindowCandidate {
            hwnd: 0x20,
            area: 1,
            iconic: true,
            console: is_console_class("SDL_app"),
            ..console.clone()
        };
        let hidden = WindowCandidate {
            visible: false,
            iconic: false,
            ..game.clone()
        };
        for game in [game, hidden] {
            assert_eq!(select_main_window(7, &[console.clone(), game]), Some(0x20));
        }
        assert_eq!(select_main_window(7, &[console]), Some(0x10));
    }
}
