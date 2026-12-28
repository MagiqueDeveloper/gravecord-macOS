//! Reloading the client: the official desktop menu's "Reload" (`Ctrl+R`) reloads the page of the focused window. This
//! client has no page to reload, so the process starts over: a new copy is launched and waits for this one to exit
//! before it claims the single instance, as the updater's `--launch` does.
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// The environment variable that tells a relaunched copy which process to wait for.
const WAIT_FOR_PID: &str = "GRAVECORD_RELAUNCH_AFTER";
/// How long the new copy waits for the old one to exit before it carries on anyway.
const WAIT_LIMIT: Duration = Duration::from_secs(15);

/// The arguments a new copy gets: this one's without the login start's flags, so a restart the user asked for opens
/// the window in front.
fn successor_args(args: impl Iterator<Item = OsString>) -> Vec<OsString> {
    use crate::autostart::{ARG_INACTIVE, ARG_MINIMIZED};
    args.filter(|arg| arg != ARG_MINIMIZED && arg != ARG_INACTIVE)
        .collect()
}

/// Starts a new copy of this executable with `successor_args`, to take over once this process has exited. The caller
/// quits the app right after. A capture run never relaunches.
pub fn start_successor() -> std::io::Result<()> {
    if crate::ui::mac_update_in_progress() {
        return Err(std::io::Error::other("an update is already in progress"));
    }
    if crate::storage::is_capture_run() {
        return Err(std::io::Error::other("a capture run does not relaunch"));
    }
    let exe = std::env::current_exe()?;
    let args = successor_args(std::env::args_os().skip(1));
    successor_command(&exe, args).spawn().map(drop)
}

fn successor_command(exe: &Path, args: Vec<OsString>) -> Command {
    let mut command = Command::new(exe);
    command
        .args(args)
        .env(WAIT_FOR_PID, std::process::id().to_string());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NEW_PROCESS_GROUP | crate::power::START_PRIORITY);
    }
    command
}

/// A relaunched copy blocks here, before the instance claim, until the process that started it has exited.
pub fn wait_for_predecessor() {
    let Some(value) = std::env::var_os(WAIT_FOR_PID) else {
        return;
    };
    // Children of this process must not wait for it again.
    unsafe { std::env::remove_var(WAIT_FOR_PID) };
    if let Some(pid) = value.to_str().and_then(parse_pid) {
        wait_for_exit(pid);
    }
}

fn parse_pid(text: &str) -> Option<u32> {
    text.trim().parse().ok().filter(|pid| *pid != 0)
}

#[cfg(windows)]
fn wait_for_exit(pid: u32) {
    use windows::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };
    // A process that cannot be opened has already exited.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return;
    };
    unsafe {
        WaitForSingleObject(handle, WAIT_LIMIT.as_millis() as u32);
        let _ = CloseHandle(handle);
    }
}

#[cfg(target_os = "macos")]
fn is_pid_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: `sig == 0` checks whether the process exists without sending a signal.
    if unsafe { kill(pid, 0) } == 0 {
        return true;
    }
    // EPERM (1) means the process exists even though we cannot signal it; ESRCH means it exited.
    std::io::Error::last_os_error().raw_os_error() == Some(1)
}

#[cfg(target_os = "macos")]
fn wait_for_exit(pid: u32) {
    let started = std::time::Instant::now();
    while is_pid_alive(pid) && started.elapsed() < WAIT_LIMIT {
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn wait_for_exit(pid: u32) {
    let alive = std::path::PathBuf::from(format!("/proc/{pid}"));
    let started = std::time::Instant::now();
    while alive.exists() && started.elapsed() < WAIT_LIMIT {
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restart_after_a_minimized_start_shows_the_window() {
        let args = ["--start-inactive", "--start-minimized", "--profile", "a b"].map(OsString::from);
        assert_eq!(successor_args(args.into_iter()), ["--profile", "a b"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_restart_from_the_background_starts_at_normal_priority() {
        let args = ["-n", "30", "127.0.0.1"].map(OsString::from).to_vec();
        let class =
            crate::power::class_started_from_idle(successor_command(Path::new("ping"), args));
        assert_eq!(class, crate::power::START_PRIORITY);
    }

    #[test]
    fn the_pid_variable_parses_and_rejects_junk() {
        assert_eq!(parse_pid("4242"), Some(4242));
        assert_eq!(parse_pid(" 7 "), Some(7));
        assert_eq!(parse_pid("0"), None);
        assert_eq!(parse_pid("abc"), None);
        assert_eq!(parse_pid(""), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_pid_check_detects_current_process_and_rejects_zero() {
        assert!(is_pid_alive(std::process::id()));
        assert!(!is_pid_alive(0));
    }
}
