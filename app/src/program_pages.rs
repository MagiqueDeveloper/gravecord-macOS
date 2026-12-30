//! The program's own code and data, asked for from the disk before the window needs them. Windows loads a page of the
//! exe when something touches it first, so the first settings page or the first server page waited for hundreds of
//! single reads, each for as long as a busy disk takes. One request per piece brings the whole file into the memory
//! the system may take back at any time: the pages do not count as the program's until it uses them.

use crate::memory_pressure::Level;
use std::ops::Range;

/// In one request. Small, so that a page the window waits for gets its turn between two of them.
const PIECE: usize = 4 << 20;

/// The addresses of the running exe: the module that holds this function.
fn image() -> Option<Range<usize>> {
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    use windows::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut region = MEMORY_BASIC_INFORMATION::default();
    let mut module = MODULEINFO::default();
    // SAFETY: both calls write only into the structures given to them, whose sizes they are told; the module they ask
    // about is the one this code runs from, which stays loaded.
    unsafe {
        let here = image as fn() -> Option<Range<usize>> as *const std::ffi::c_void;
        if VirtualQuery(
            Some(here),
            &mut region,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        ) == 0
        {
            return None;
        }
        GetModuleInformation(
            GetCurrentProcess(),
            HMODULE(region.AllocationBase),
            &mut module,
            size_of::<MODULEINFO>() as u32,
        )
        .ok()?;
    }
    let start = module.lpBaseOfDll as usize;
    Some(start..start + module.SizeOfImage as usize)
}

/// `range` in pieces of [`PIECE`] bytes, the last one with what is left.
fn pieces(range: Range<usize>) -> impl Iterator<Item = Range<usize>> {
    let end = range.end;
    range
        .step_by(PIECE)
        .map(move |start| start..(start + PIECE).min(end))
}

/// Asks for all pages of the exe and returns how many bytes the system took the request for. Nothing is asked for
/// while memory is short (`level`): the pages would push out others that are in use. Blocks while the disk reads.
pub(crate) fn read_ahead(level: Level) -> usize {
    use windows::Win32::System::Memory::{PrefetchVirtualMemory, WIN32_MEMORY_RANGE_ENTRY};
    use windows::Win32::System::Threading::GetCurrentProcess;
    if level != Level::Normal {
        return 0;
    }
    let Some(image) = image() else {
        return 0;
    };
    pieces(image)
        .filter(|piece| {
            let entry = WIN32_MEMORY_RANGE_ENTRY {
                VirtualAddress: piece.start as *mut std::ffi::c_void,
                NumberOfBytes: piece.len(),
            };
            // SAFETY: the range lies in the loaded exe, and the call changes no memory.
            unsafe { PrefetchVirtualMemory(GetCurrentProcess(), &[entry], 0) }.is_ok()
        })
        .map(|piece| piece.len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_exe_is_asked_for_and_nothing_while_memory_is_short() {
        static DATA: [u8; 3] = [1, 2, 3];
        let image = image().unwrap();
        assert!(image.contains(&(read_ahead as fn(Level) -> usize as usize)));
        assert!(image.contains(&(DATA.as_ptr() as usize)));
        assert_eq!(read_ahead(Level::Normal), image.len());
        assert_eq!(read_ahead(Level::Moderate), 0);
        assert_eq!(read_ahead(Level::Critical), 0);
    }

    #[test]
    fn the_pieces_follow_each_other_to_the_end() {
        let range = 4096..4096 + 2 * PIECE + 10;
        let pieces: Vec<_> = pieces(range.clone()).collect();
        assert_eq!(pieces.len(), 3);
        assert_eq!(pieces[0].start, range.start);
        assert_eq!(pieces[2], range.end - 10..range.end);
        assert!(pieces.windows(2).all(|two| two[0].end == two[1].start));
    }
}
