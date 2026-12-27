use super::{MAX_PROCESSES, Process};
use core_foundation::{base::CFType, dictionary::CFDictionary, number::CFNumber, string::CFString};
use core_graphics::{
    display::CGDisplay,
    geometry::CGRect,
    window::{
        copy_window_info, kCGNullWindowID, kCGWindowListExcludeDesktopElements,
        kCGWindowListOptionAll, kCGWindowListOptionIncludingWindow,
        kCGWindowListOptionOnScreenOnly,
    },
};
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    mem::MaybeUninit,
    path::Path,
    time::Duration,
};

const PROC_PIDT_SHORTBSDINFO: i32 = 13;

#[repr(C)]
#[allow(dead_code)]
struct ProcBsdShortInfo {
    pbsi_pid: u32,
    pbsi_ppid: u32,
    pbsi_pgid: u32,
    pbsi_status: u32,
    pbsi_comm: [u8; 16],
    pbsi_flags: u32,
    pbsi_uid: u32,
    pbsi_gid: u32,
    pbsi_ruid: u32,
    pbsi_rgid: u32,
    pbsi_svuid: u32,
    pbsi_svgid: u32,
    pbsi_rfu: u32,
}

const _: () = assert!(std::mem::size_of::<ProcBsdShortInfo>() == 64);

unsafe extern "C" {
    fn proc_pidinfo(pid: i32, flavor: i32, arg: u64, buffer: *mut c_void, buffersize: i32) -> i32;
}

fn parent_pid(pid: u32) -> u32 {
    let Ok(pid) = i32::try_from(pid) else {
        return 0;
    };
    let mut info = MaybeUninit::<ProcBsdShortInfo>::zeroed();
    let size = std::mem::size_of::<ProcBsdShortInfo>() as i32;
    // SAFETY: `info` is a valid, zero-initialized buffer of `size` bytes matching `PROC_PIDT_SHORTBSDINFO`.
    let read = unsafe {
        proc_pidinfo(
            pid,
            PROC_PIDT_SHORTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read < size {
        return 0;
    }
    // SAFETY: `proc_pidinfo` populated the full `ProcBsdShortInfo` struct when `read >= size`.
    unsafe { info.assume_init().pbsi_ppid }
}

pub fn running_processes() -> std::io::Result<Vec<Process>> {
    Ok(autoreleasepool(|_| {
        NSWorkspace::sharedWorkspace()
            .runningApplications()
            .to_vec()
            .into_iter()
            .take(MAX_PROCESSES)
            .filter_map(|app| {
                let pid = u32::try_from(app.processIdentifier())
                    .ok()
                    .filter(|&pid| pid != 0)?;
                let path = app.executableURL()?.path()?.to_string();
                let name = Path::new(&path).file_name()?.to_str()?.to_owned();
                Some(Process {
                    pid,
                    parent_pid: parent_pid(pid),
                    name,
                    path,
                    cmdline: None,
                    elevated: false,
                })
            })
            .collect()
    }))
}

pub fn foreground_pid() -> Option<u32> {
    autoreleasepool(|_| {
        u32::try_from(
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()?
                .processIdentifier(),
        )
        .ok()
        .filter(|&pid| pid != 0)
    })
}

pub fn process_age(pid: u32) -> Option<Duration> {
    autoreleasepool(|_| {
        let app =
            NSRunningApplication::runningApplicationWithProcessIdentifier(pid.try_into().ok()?)?;
        Duration::try_from_secs_f64(-app.launchDate()?.timeIntervalSinceNow()).ok()
    })
}

/// Window owners and dimensions are available without screen recording access.
fn windows(on_screen: bool) -> Vec<(u32, u64, CGRect, Option<String>)> {
    let scope = if on_screen {
        kCGWindowListOptionOnScreenOnly
    } else {
        kCGWindowListOptionAll
    };
    let Some(windows) =
        copy_window_info(scope | kCGWindowListExcludeDesktopElements, kCGNullWindowID)
    else {
        return Vec::new();
    };
    let owner = CFString::from_static_string("kCGWindowOwnerPID");
    let id = CFString::from_static_string("kCGWindowNumber");
    let layer = CFString::from_static_string("kCGWindowLayer");
    let title = CFString::from_static_string("kCGWindowName");
    let bounds = CFString::from_static_string("kCGWindowBounds");
    windows
        .iter()
        .take(MAX_PROCESSES)
        .filter_map(|entry| {
            // The array owns each reference for the duration of the iteration.
            use core_foundation::base::TCFType;
            let entry = unsafe { CFType::wrap_under_get_rule(*entry) };
            let dictionary = entry.downcast::<CFDictionary>()?;
            let get = |key: &CFString| {
                dictionary
                    .find(key.as_concrete_TypeRef().cast())
                    .map(|value| {
                        // Quartz window metadata dictionaries contain CF objects for all fields.
                        unsafe { CFType::wrap_under_get_rule(*value) }
                    })
            };
            let number = |key: &CFString| get(key)?.downcast::<CFNumber>()?.to_i64();
            if number(&layer)? != 0 {
                return None;
            }
            let rect =
                CGRect::from_dict_representation(&get(&bounds)?.downcast::<CFDictionary>()?)?;
            if rect.size.width < 160.0 || rect.size.height < 90.0 {
                return None;
            }
            Some((
                number(&owner)?.try_into().ok()?,
                number(&id)?.try_into().ok()?,
                rect,
                get(&title)
                    .and_then(|name| name.downcast::<CFString>())
                    .map(|name| name.to_string()),
            ))
        })
        .collect()
}

pub fn windowed_programs() -> (HashSet<u32>, HashMap<u32, String>) {
    let mut pids = HashSet::new();
    let mut titles = HashMap::new();
    for (pid, _, _, title) in windows(false) {
        pids.insert(pid);
        // Quartz omits other apps' titles without screen recording access.
        if let Some(title) = title.filter(|title| !title.is_empty()) {
            titles.entry(pid).or_insert(title);
        }
    }
    (pids, titles)
}

pub fn foreground_fills_screen() -> bool {
    let Some(pid) = foreground_pid() else {
        return false;
    };
    let Some((_, _, rect, _)) = windows(true).into_iter().find(|window| window.0 == pid) else {
        return false;
    };
    CGDisplay::active_displays().is_ok_and(|displays| {
        displays.into_iter().any(|id| {
            let screen = CGDisplay::new(id).bounds();
            screen.origin.x == rect.origin.x
                && screen.origin.y == rect.origin.y
                && screen.size.width == rect.size.width
                && screen.size.height == rect.size.height
        })
    })
}

pub fn main_window(pid: u32) -> Option<u64> {
    windows(false)
        .into_iter()
        .filter(|window| window.0 == pid)
        .max_by_key(|(_, _, rect, _)| (rect.size.width * rect.size.height) as u64)
        .map(|(_, id, _, _)| id)
}

pub fn window_pid(hwnd: u64) -> Option<u32> {
    let window_id = u32::try_from(hwnd)
        .ok()
        .filter(|&id| id != kCGNullWindowID)?;
    let windows = copy_window_info(kCGWindowListOptionIncludingWindow, window_id)?;
    let owner_key = CFString::from_static_string("kCGWindowOwnerPID");
    let number_key = CFString::from_static_string("kCGWindowNumber");
    for entry in windows.iter() {
        use core_foundation::base::TCFType;
        // SAFETY: The array owns each reference for the duration of the iteration.
        let entry = unsafe { CFType::wrap_under_get_rule(*entry) };
        let Some(dictionary) = entry.downcast::<CFDictionary>() else {
            continue;
        };
        let get_number = |key: &CFString| {
            dictionary
                .find(key.as_concrete_TypeRef().cast())
                .and_then(|value| {
                    // SAFETY: Quartz window metadata dictionaries contain CF objects for all fields.
                    unsafe { CFType::wrap_under_get_rule(*value) }
                        .downcast::<CFNumber>()?
                        .to_i64()
                })
        };
        if get_number(&number_key).and_then(|id| u32::try_from(id).ok()) != Some(window_id) {
            continue;
        }
        return get_number(&owner_key)
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|&pid| pid != 0);
    }
    None
}

pub fn is_process_elevated(_pid: u32) -> bool {
    false
}

pub fn is_current_process_elevated() -> bool {
    false
}

/// Steam only reports running App IDs through Windows' registry on this platform, so nothing is found here.
pub fn steam_running_app_ids() -> Vec<u32> {
    Vec::new()
}
