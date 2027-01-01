//! The threads of this process, one after the other. A Toolhelp snapshot (`CreateToolhelp32Snapshot`) holds every
//! thread of the system, and `Thread32Next` maps it anew for each of them: with 5,400 threads on the PC one look cost
//! 10,900 page faults and tens of milliseconds, each fault under the lock of the process's memory. This asks the system
//! for the process's own threads only.

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetThreadId, THREAD_QUERY_LIMITED_INFORMATION,
};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtGetNextThread(
        process: HANDLE,
        thread: HANDLE,
        access: u32,
        attributes: u32,
        flags: u32,
        next: *mut HANDLE,
    ) -> i32;
}

struct Thread(HANDLE);

impl Drop for Thread {
    fn drop(&mut self) {
        // SAFETY: a handle the system gave us, closed once.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Calls `see` with the id of each thread of this process and a handle that may query it
/// (`THREAD_QUERY_LIMITED_INFORMATION`), closed after the call. Returns how many there were.
pub(crate) fn each(mut see: impl FnMut(u32, HANDLE)) -> usize {
    let mut last: Option<Thread> = None;
    let mut count = 0;
    loop {
        let mut next = HANDLE::default();
        // SAFETY: the process's own handle, the handle of the thread before (still open) or none, and a local to write to.
        let status = unsafe {
            NtGetNextThread(
                GetCurrentProcess(),
                last.as_ref().map_or(HANDLE::default(), |thread| thread.0),
                THREAD_QUERY_LIMITED_INFORMATION.0,
                0,
                0,
                &mut next,
            )
        };
        if status < 0 || next.is_invalid() {
            return count;
        }
        let thread = last.insert(Thread(next));
        count += 1;
        // SAFETY: the handle is open.
        see(unsafe { GetThreadId(thread.0) }, thread.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, GetProcessIdOfThread,
    };

    /// Nothing but this process's threads is looked at, so the work does not grow with what else runs on the PC.
    #[test]
    fn only_the_threads_of_this_process_are_looked_at() {
        let (tell, told) = std::sync::mpsc::channel();
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || {
            tell.send(unsafe { GetCurrentThreadId() }).unwrap();
            let _ = stopped.recv();
        });
        let other_id = told.recv().unwrap();
        let mut seen = Vec::new();
        let count = each(|id, thread| {
            assert_eq!(unsafe { GetProcessIdOfThread(thread) }, unsafe {
                GetCurrentProcessId()
            });
            seen.push(id);
        });
        assert_eq!(count, seen.len());
        for id in [other_id, unsafe { GetCurrentThreadId() }] {
            assert_eq!(seen.iter().filter(|seen| **seen == id).count(), 1);
        }
        drop(stop);
        other.join().unwrap();
    }
}
