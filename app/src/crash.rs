//! Crashes that are not panics: an access violation in a driver or a codec ends the process with nothing written, and
//! the log only stops. What went down where is added to `panic.log` from inside the crash, Windows is asked to start the
//! app again, and a bug report takes the crashes Windows itself noted, which also holds those that end a process past any
//! handler (a broken heap, `__fastfail`).

use std::{
    ffi::c_void,
    fmt::Write as _,
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, EXCEPTION_ACCESS_VIOLATION, HANDLE, HMODULE},
        Storage::FileSystem::{
            CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_ALWAYS, WriteFile,
        },
        System::{
            Diagnostics::Debug::{
                EXCEPTION_POINTERS, RtlCaptureStackBackTrace, SetUnhandledExceptionFilter,
            },
            EventLog::{
                EVT_HANDLE, EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath,
                EvtQueryReverseDirection, EvtRender, EvtRenderEventXml,
            },
            LibraryLoader::{
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
                GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
                GetModuleHandleExW,
            },
            Recovery::{
                RESTART_NO_HANG, RESTART_NO_PATCH, RESTART_NO_REBOOT, RegisterApplicationRestart,
                UnregisterApplicationRestart,
            },
            SystemInformation::GetSystemTime,
            Threading::{GetCurrentThread, GetCurrentThreadId, GetThreadDescription},
        },
    },
    core::{PCWSTR, w},
};

/// Everything the handler needs, made while the process is well: the crash may have been in the allocator.
struct Notes {
    path: Vec<u16>,
    build: String,
}
static NOTES: OnceLock<Notes> = OnceLock::new();
static WRITTEN: AtomicBool = AtomicBool::new(false);
static LEAVING: AtomicBool = AtomicBool::new(false);

/// A line put together on the stack.
struct Line {
    bytes: [u8; 400],
    length: usize,
}

impl Line {
    const fn new() -> Self {
        Self {
            bytes: [0; 400],
            length: 0,
        }
    }
}

impl std::fmt::Write for Line {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let free = self.bytes.len() - self.length;
        let taken = text.len().min(free);
        self.bytes[self.length..self.length + taken].copy_from_slice(&text.as_bytes()[..taken]);
        self.length += taken;
        Ok(())
    }
}

/// Crashes from here on are written to `panic.log` in `dir`.
pub fn record(dir: &Path, build: String) {
    use std::os::windows::ffi::OsStrExt as _;
    let _ = std::fs::create_dir_all(dir);
    let path = dir.join("panic.log");
    let path = path.as_os_str().encode_wide().chain([0]).collect();
    if NOTES.set(Notes { path, build }).is_ok() {
        // SAFETY: the handler is a plain function that lives as long as the process.
        unsafe { SetUnhandledExceptionFilter(Some(crashed)) };
    }
}

/// Windows starts the app again after a crash. It does so only when the app had run for a minute, so one that crashes at
/// its start is not started over and over. A hang, an update and a restart of the PC are left alone.
pub fn come_back() {
    // SAFETY: an empty command line and plain flags.
    let asked = unsafe {
        RegisterApplicationRestart(
            PCWSTR::null(),
            RESTART_NO_HANG | RESTART_NO_PATCH | RESTART_NO_REBOOT,
        )
    };
    if let Err(error) = asked {
        tracing::debug!(%error, "Windows takes no restart after a crash");
    }
}

/// The app quits: a crash on the last steps must not bring back what was closed, or stand in the way of an update.
pub fn leaving() {
    LEAVING.store(true, Ordering::Release);
    // SAFETY: takes nothing and only forgets the request of `come_back`.
    let _ = unsafe { UnregisterApplicationRestart() };
}

/// Runs on the thread that crashed: no allocation, no lock of ours, and every line is in the file before the next one is
/// made, since looking at the stack can go wrong as well.
unsafe extern "system" fn crashed(info: *const EXCEPTION_POINTERS) -> i32 {
    /// `EXCEPTION_CONTINUE_SEARCH`: Windows goes on as without this handler.
    const GO_ON: i32 = 0;
    let Some(notes) = NOTES.get() else {
        return GO_ON;
    };
    if WRITTEN.swap(true, Ordering::AcqRel) {
        return GO_ON;
    }
    // SAFETY: Windows hands the handler valid records; the file name ends in a zero; the buffers live on this stack.
    unsafe {
        let Ok(file) = CreateFileW(
            PCWSTR(notes.path.as_ptr()),
            FILE_APPEND_DATA.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) else {
            return GO_ON;
        };
        let now = GetSystemTime();
        let mut line = Line::new();
        let _ = writeln!(
            line,
            "=== {:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z crash {}{}",
            now.wYear,
            now.wMonth,
            now.wDay,
            now.wHour,
            now.wMinute,
            now.wSecond,
            notes.build,
            if LEAVING.load(Ordering::Acquire) {
                " while quitting"
            } else {
                ""
            }
        );
        put(file, &line);
        if let Some(record) = info.as_ref().and_then(|info| info.ExceptionRecord.as_ref()) {
            let mut line = Line::new();
            let _ = write!(line, "code {:#010x} at ", record.ExceptionCode.0);
            place(&mut line, record.ExceptionAddress);
            if record.ExceptionCode == EXCEPTION_ACCESS_VIOLATION && record.NumberParameters >= 2 {
                let what = match record.ExceptionInformation[0] {
                    0 => "reading",
                    1 => "writing",
                    _ => "running",
                };
                let _ = write!(line, ", {what} {:#x}", record.ExceptionInformation[1]);
            }
            let _ = writeln!(line);
            put(file, &line);
        }
        let mut frames = [std::ptr::null_mut::<c_void>(); 48];
        let count = RtlCaptureStackBackTrace(1, &mut frames, None);
        for frame in &frames[..usize::from(count)] {
            let mut line = Line::new();
            let _ = write!(line, "  ");
            place(&mut line, *frame);
            let _ = writeln!(line);
            put(file, &line);
        }
        let mut line = Line::new();
        let _ = write!(line, "thread {}", GetCurrentThreadId());
        if let Ok(name) = GetThreadDescription(GetCurrentThread()) {
            let _ = write!(line, " ");
            wide(&mut line, name.as_wide());
        }
        let _ = writeln!(line, "\n");
        put(file, &line);
        let _ = CloseHandle(file);
    }
    GO_ON
}

unsafe fn put(file: HANDLE, line: &Line) {
    // SAFETY: an open file and a buffer of this length.
    let _ = unsafe { WriteFile(file, Some(&line.bytes[..line.length]), None, None) };
}

fn wide(line: &mut Line, text: &[u16]) {
    for letter in char::decode_utf16(text.iter().copied()) {
        let _ = line.write_char(letter.unwrap_or('?'));
    }
}

/// `module.dll+0x1234`, without the folder, which can hold the name of a person.
unsafe fn place(line: &mut Line, address: *const c_void) {
    let mut module = HMODULE::default();
    // SAFETY: the address is only looked up; the module is not held.
    let known = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(address.cast()),
            &mut module,
        )
    };
    if known.is_err() {
        let _ = write!(line, "{address:p} (no module)");
        return;
    }
    let mut name = [0u16; 260];
    // SAFETY: a module of this process and a buffer with its length.
    let length = unsafe { GetModuleFileNameW(Some(module), &mut name) } as usize;
    let name = &name[..length.min(name.len())];
    let file = name
        .iter()
        .rposition(|letter| *letter == u16::from(b'\\'))
        .map_or(name, |at| &name[at + 1..]);
    wide(line, file);
    let _ = write!(line, "+{:#x}", address as usize - module.0 as usize);
}

/// How far back a bug report looks, and how many entries it takes.
const NOTED: &str = "1209600000";
const MOST: usize = 20;

/// The crashes and hangs of this program that Windows noted in the last two weeks, newest first, one a line: when, and
/// which module went down where. The entries' paths are left out.
pub fn noted_by_windows() -> Option<String> {
    let program = std::env::current_exe().ok()?;
    let program = program.file_name()?.to_str()?;
    if program.contains(['\'', '"', '&', '<']) {
        return None;
    }
    let query = format!(
        "*[System[Provider[@Name='Application Error' or @Name='Application Hang'] and \
         TimeCreated[timediff(@SystemTime) <= {NOTED}]]] and *[EventData[Data='{program}']]"
    );
    let query: Vec<u16> = query.encode_utf16().chain([0]).collect();
    let mut lines = Vec::new();
    // SAFETY: the query ends in a zero and every handle is closed once.
    unsafe {
        let found = EvtQuery(
            None,
            w!("Application"),
            PCWSTR(query.as_ptr()),
            EvtQueryChannelPath.0 | EvtQueryReverseDirection.0,
        )
        .ok()?;
        while lines.len() < MOST {
            let mut events = [0isize; 1];
            let mut returned = 0;
            if EvtNext(found, &mut events, 2000, 0, &mut returned).is_err() || returned == 0 {
                break;
            }
            let event = EVT_HANDLE(events[0]);
            if let Some(line) = event_xml(event).as_deref().and_then(event_line) {
                lines.push(line);
            }
            let _ = EvtClose(event);
        }
        let _ = EvtClose(found);
    }
    (!lines.is_empty()).then(|| lines.join("\n") + "\n")
}

unsafe fn event_xml(event: EVT_HANDLE) -> Option<String> {
    let mut text = vec![0u16; 16 * 1024];
    let (mut used, mut properties) = (0, 0);
    // SAFETY: the buffer is given with its size in bytes.
    unsafe {
        EvtRender(
            None,
            event,
            EvtRenderEventXml.0,
            (text.len() * 2) as u32,
            Some(text.as_mut_ptr().cast()),
            &mut used,
            &mut properties,
        )
    }
    .ok()?;
    text.truncate(used as usize / 2);
    Some(
        String::from_utf16_lossy(&text)
            .trim_end_matches('\0')
            .to_owned(),
    )
}

/// An entry of Windows' application log as one line. `Application Error` holds, in this order: program, version, its
/// time stamp, module, version, its time stamp, code, offset; `Application Hang` the program and its version.
fn event_line(xml: &str) -> Option<String> {
    let when = xml
        .split_once("SystemTime=")
        .and_then(|(_, rest)| rest.get(1..20))?;
    let data: Vec<&str> = xml
        .split("<Data")
        .skip(1)
        .map(|part| {
            let part = part.split_once('>').map_or("", |(_, rest)| rest);
            part.split_once("</Data>").map_or("", |(value, _)| value)
        })
        .collect();
    if xml.contains("Application Hang") {
        return Some(format!("{when}Z hang {}", data.get(1)?));
    }
    let [_, version, _, module, module_version, _, code, offset, ..] = data[..] else {
        return None;
    };
    Some(format!(
        "{when}Z crash {version} in {module} {module_version} code {code} offset {offset}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHILD: &str = "GRAVECORD_CRASH_TEST_DIR";

    /// The process that crashes in the test below; alone it does nothing.
    #[test]
    fn the_process_that_crashes() {
        use windows::Win32::System::Diagnostics::Debug::{
            SEM_NOGPFAULTERRORBOX, SetErrorMode,
        };
        let Some(dir) = std::env::var_os(CHILD) else {
            return;
        };
        // SAFETY: no error window for this process, then the crash it is here for.
        unsafe {
            SetErrorMode(SEM_NOGPFAULTERRORBOX);
            record(Path::new(&dir), "build 1.2.3".into());
            std::ptr::write_volatile(std::hint::black_box(0x10 as *mut u32), 1);
        }
    }

    #[test]
    fn a_crash_names_its_place_in_the_log() {
        let dir = std::env::temp_dir().join(format!("gravecord-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("panic.log"), "an older entry\n").unwrap();
        let program = std::env::current_exe().unwrap();
        let module = module_path!().split_once("::").unwrap().1;
        let ended = std::process::Command::new(&program)
            .args(["--exact", &format!("{module}::the_process_that_crashes")])
            .env(CHILD, &dir)
            .output()
            .unwrap();
        assert!(!ended.status.success());
        let log = std::fs::read_to_string(dir.join("panic.log")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let name = program.file_name().unwrap().to_str().unwrap();
        assert!(log.starts_with("an older entry\n=== 20"), "{log}");
        assert!(log.contains("Z crash build 1.2.3\n"), "{log}");
        assert!(
            log.contains(&format!("code 0xc0000005 at {name}+0x")) && log.contains(", writing 0x10"),
            "{log}"
        );
        assert!(log.matches("\n  ").count() > 3, "{log}");
        assert!(log.contains("the_process_that_crashes"), "{log}");
        assert!(!log.contains(":\\"), "a folder in {log}");
    }

    #[test]
    fn an_entry_of_windows_becomes_one_line_without_paths() {
        let error = "<Event><System><Provider Name='Application Error'/><EventID>1000</EventID>\
            <TimeCreated SystemTime='2027-01-01T08:25:07.5190000Z'/></System><EventData>\
            <Data Name='AppName'>gravecord.exe</Data><Data Name='AppVersion'>0.7.2.0</Data>\
            <Data Name='AppTimeStamp'>1</Data><Data Name='ModuleName'>mfx.dll</Data>\
            <Data Name='ModuleVersion'>1.2.3.4</Data><Data Name='ModuleTimeStamp'>2</Data>\
            <Data Name='ExceptionCode'>c0000005</Data><Data Name='FaultingOffset'>000123</Data>\
            <Data Name='ProcessId'>9</Data><Data Name='AppPath'>C:\\Users\\someone\\x</Data>\
            </EventData></Event>";
        assert_eq!(
            event_line(error).unwrap(),
            "2027-01-01T08:25:07Z crash 0.7.2.0 in mfx.dll 1.2.3.4 code c0000005 offset 000123"
        );
        // Older versions of Windows give the values no names.
        let plain = error.replace(" Name='ModuleName'", "").replace(" Name='AppName'", "");
        assert_eq!(event_line(&plain), event_line(error));
        let hang = "<Event><System><Provider Name='Application Hang'/>\
            <TimeCreated SystemTime='2027-01-01T08:25:07.5190000Z'/></System><EventData>\
            <Data>gravecord.exe</Data><Data>0.7.2.0</Data><Data>12</Data></EventData></Event>";
        assert_eq!(
            event_line(hang).unwrap(),
            "2027-01-01T08:25:07Z hang 0.7.2.0"
        );
        assert_eq!(event_line("<Event/>"), None);
    }

    /// The real log of this PC is asked; whatever it holds, the answer names no folder.
    #[test]
    fn the_log_of_windows_can_be_asked() {
        if let Some(lines) = noted_by_windows() {
            assert!(!lines.contains(":\\"), "{lines}");
        }
    }
}
