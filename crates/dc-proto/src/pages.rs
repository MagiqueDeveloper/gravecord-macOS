//! Address space reserved once, whose parts get memory when they are needed and give it back afterwards.

#[cfg(windows)]
mod system {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
        VirtualAlloc, VirtualFree,
    };

    pub(super) fn reserve(size: usize) -> usize {
        // SAFETY: reserves address space at a place the system picks.
        unsafe { VirtualAlloc(std::ptr::null(), size, MEM_RESERVE, PAGE_NOACCESS) as usize }
    }

    pub(super) unsafe fn release(start: usize, _size: usize) {
        // SAFETY: the caller's.
        unsafe { VirtualFree(start as *mut _, 0, MEM_RELEASE) };
    }

    pub(super) unsafe fn commit(start: usize, size: usize) -> bool {
        // SAFETY: the caller's.
        unsafe { !VirtualAlloc(start as *const _, size, MEM_COMMIT, PAGE_READWRITE).is_null() }
    }

    pub(super) unsafe fn decommit(start: usize, size: usize) {
        // SAFETY: the caller's.
        unsafe { VirtualFree(start as *mut _, size, MEM_DECOMMIT) };
    }
}

#[cfg(target_os = "linux")]
mod system {
    pub(super) fn reserve(size: usize) -> usize {
        // SAFETY: reserves address space at a place the system picks.
        let start = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if start == libc::MAP_FAILED { 0 } else { start as usize }
    }

    pub(super) unsafe fn release(start: usize, size: usize) {
        // SAFETY: the caller's.
        unsafe { libc::munmap(start as *mut _, size) };
    }

    pub(super) unsafe fn commit(start: usize, size: usize) -> bool {
        // SAFETY: the caller's.
        unsafe { libc::mprotect(start as *mut _, size, libc::PROT_READ | libc::PROT_WRITE) == 0 }
    }

    pub(super) unsafe fn decommit(start: usize, size: usize) {
        // SAFETY: the caller's. The range stays mapped throughout, so nothing else can be mapped into it.
        unsafe {
            if libc::madvise(start as *mut _, size, libc::MADV_DONTNEED) != 0 {
                // Memory locked with `mlockall` cannot be given back; the next user still expects zeros.
                (start as *mut u8).write_bytes(0, size);
            }
            // Where this fails the range stays writable, without memory.
            libc::mprotect(start as *mut _, size, libc::PROT_NONE);
        }
    }
}

/// Makes [`commit`] fail, for a test.
#[cfg(test)]
pub(crate) static REFUSE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `size` bytes of address space without memory, 0 when the system has none.
pub(crate) fn reserve(size: usize) -> usize {
    system::reserve(size)
}

/// Gives up a whole reservation.
///
/// # Safety
/// `start` and `size` are those of a [`reserve`], and nothing uses it.
pub(crate) unsafe fn release(start: usize, size: usize) {
    unsafe { system::release(start, size) }
}

/// Gives a part of a reservation zeroed memory; `false` when the system refuses.
///
/// # Safety
/// The range is whole pages of a reservation, without memory and in nobody's use.
pub(crate) unsafe fn commit(start: usize, size: usize) -> bool {
    #[cfg(test)]
    if REFUSE.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    unsafe { system::commit(start, size) }
}

/// Gives the memory of a part of a reservation back to the system.
///
/// # Safety
/// The range was committed and nothing uses it.
pub(crate) unsafe fn decommit(start: usize, size: usize) {
    unsafe { system::decommit(start, size) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reservation_gets_zeroed_memory_again_after_it_gave_it_back() {
        const PART: usize = 64 * 1024;
        assert_eq!(reserve(usize::MAX / 2), 0);
        let start = reserve(4 * PART);
        assert_ne!(start, 0);
        let part = start + PART;
        for _ in 0..3 {
            // SAFETY: a part of the reservation only this test uses.
            unsafe {
                assert!(system::commit(part, PART));
                let bytes = std::slice::from_raw_parts_mut(part as *mut u8, PART);
                assert!(bytes.iter().all(|byte| *byte == 0));
                bytes.fill(7);
                decommit(part, PART);
            }
        }
        // SAFETY: nothing uses the reservation any more.
        unsafe { release(start, 4 * PART) };
    }
}
