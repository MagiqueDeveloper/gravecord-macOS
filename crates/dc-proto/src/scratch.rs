//! Memory for large trees that live for a moment: a parsed READY, a page of a member list. Built on the process heap,
//! hundreds of thousands of short-lived small blocks lie between the blocks the stores copy out of them, and the pages
//! they leave half empty stay with the process for good. [`Alloc`] is the system allocator with two additions. What a
//! thread allocates inside [`scope`] comes from segments of address space of its own, handed out from front to back,
//! and a segment goes back to the system as a whole once everything in it was freed, by any thread. Outside a scope small
//! blocks come packed from `small`, and larger ones from the system allocator, which is all there is on platforms
//! other than Windows.

#[cfg(windows)]
use crate::small;
use std::alloc::{GlobalAlloc, Layout, System};

/// A payload of at least this many bytes is parsed inside a [`scope`]; a smaller one is not worth a segment.
pub const LARGE_PAYLOAD: usize = 64 * 1024;

/// The global allocator: the segments of [`scope`] inside one, spans of small blocks (`small`), and `System`.
pub struct Alloc;

/// Runs `make` with this thread's allocations in segments. What it returns may live on and be freed anywhere; a block
/// that outlives the others keeps its whole segment.
pub fn scope<R>(make: impl FnOnce() -> R) -> R {
    #[cfg(windows)]
    let _scope = segments::enter();
    make()
}

/// [`scope`] for a payload of `bytes`, when that is large.
pub fn scope_for<R>(bytes: usize, make: impl FnOnce() -> R) -> R {
    if bytes >= LARGE_PAYLOAD {
        scope(make)
    } else {
        make()
    }
}

/// How many segments hold memory now.
pub fn segments_in_use() -> usize {
    #[cfg(windows)]
    return segments::in_use();
    #[cfg(not(windows))]
    0
}

/// The memory of the small blocks, for a report.
#[derive(Clone, Copy, Debug, Default)]
pub struct SmallBlocks {
    /// The address their memory starts at, 0 when they have none.
    pub base: usize,
    pub committed: usize,
    /// Bytes in blocks handed out.
    pub allocated: usize,
}

pub fn small_blocks() -> SmallBlocks {
    #[cfg(windows)]
    {
        let (committed, allocated) = small::usage();
        SmallBlocks {
            base: small::base(),
            committed,
            allocated,
        }
    }
    #[cfg(not(windows))]
    SmallBlocks::default()
}

/// Gives the memory of small blocks that holds none now back to the system.
pub fn release_empty() {
    #[cfg(windows)]
    small::release_empty();
}

#[cfg(not(windows))]
unsafe impl GlobalAlloc for Alloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        unsafe { System.realloc(pointer, layout, new_size) }
    }
}

// SAFETY: a block comes from `System`, a segment or a span of small blocks, and the address alone says which, so it is
// freed and resized where it was made. A segment's block is inside committed memory that no other block overlaps
// (`segments::alloc`) and that stays committed until every block of the segment was freed; the same holds for a span's
// (`small::alloc`).
#[cfg(windows)]
unsafe impl GlobalAlloc for Alloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if let Some(pointer) = segments::alloc(layout).or_else(|| small::alloc(layout)) {
            return pointer;
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // The system zeroes the memory it commits, and a segment hands out no byte twice before it is given back.
        if let Some(pointer) = segments::alloc(layout) {
            return pointer;
        }
        if let Some(pointer) = small::alloc(layout) {
            unsafe { pointer.write_bytes(0, layout.size()) };
            return pointer;
        }
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if small::free(pointer) {
            return;
        }
        match segments::of(pointer) {
            Some(segment) => segments::free(segment, 1),
            None => unsafe { System.dealloc(pointer, layout) },
        }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller promises that `new_size` is a valid size for this alignment.
        let new = unsafe { Layout::from_size_align_unchecked(new_size, layout.align()) };
        if let Some(fits) = small::fits(pointer, new) {
            if fits {
                return pointer;
            }
        } else if segments::of(pointer).is_some() {
            if new_size <= layout.size() || segments::grow(pointer, layout.size(), new_size) {
                return pointer;
            }
        } else if new_size > small::LARGEST {
            return unsafe { System.realloc(pointer, layout, new_size) };
        }
        let moved = unsafe { self.alloc(new) };
        if !moved.is_null() {
            unsafe {
                moved.copy_from_nonoverlapping(pointer, layout.size().min(new_size));
                self.dealloc(pointer, layout);
            }
        }
        moved
    }
}

#[cfg(windows)]
mod segments {
    use std::alloc::Layout;
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
        VirtualAlloc, VirtualFree,
    };

    const SEGMENT: usize = 1 << 20;
    const SEGMENTS: usize = 256;
    /// A larger block goes to the system allocator, which maps it on its own.
    const LARGEST: usize = SEGMENT / 4;
    /// What a segment counts while a thread still allocates from it, so frees meanwhile never take it to zero.
    const OPEN: u32 = 1 << 30;

    /// The address space of all segments, reserved by the first scope and kept; 0 before.
    static BASE: AtomicUsize = AtomicUsize::new(0);
    /// The threads inside a scope, so an allocation outside one looks no further.
    static SCOPES: AtomicUsize = AtomicUsize::new(0);
    /// The blocks a segment still holds, plus [`OPEN`].
    static LIVE: [AtomicU32; SEGMENTS] = [const { AtomicU32::new(0) }; SEGMENTS];
    /// Whether a segment is taken: from before its memory is committed until after it was given back.
    static TAKEN: [AtomicBool; SEGMENTS] = [const { AtomicBool::new(false) }; SEGMENTS];

    /// Where a thread allocates next.
    #[derive(Clone, Copy)]
    struct Cursor {
        depth: u32,
        /// The open segment; [`SEGMENTS`] for none.
        segment: usize,
        at: usize,
        /// Blocks handed out of the open segment.
        blocks: u32,
    }

    const CLOSED: Cursor = Cursor {
        depth: 0,
        segment: SEGMENTS,
        at: 0,
        blocks: 0,
    };

    thread_local! {
        static CURSOR: Cell<Cursor> = const { Cell::new(CLOSED) };
    }

    pub(super) struct Scope;

    pub(super) fn enter() -> Scope {
        reserve();
        SCOPES.fetch_add(1, Ordering::Relaxed);
        CURSOR.with(|cursor| {
            let mut now = cursor.get();
            now.depth += 1;
            cursor.set(now);
        });
        Scope
    }

    impl Drop for Scope {
        fn drop(&mut self) {
            CURSOR.with(|cursor| {
                let mut now = cursor.get();
                now.depth -= 1;
                if now.depth == 0 {
                    close(now);
                    now = CLOSED;
                }
                cursor.set(now);
            });
            SCOPES.fetch_sub(1, Ordering::Relaxed);
        }
    }

    fn reserve() {
        if BASE.load(Ordering::Acquire) != 0 {
            return;
        }
        // SAFETY: reserves address space at a place the system picks.
        let base = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                SEGMENT * SEGMENTS,
                MEM_RESERVE,
                PAGE_NOACCESS,
            )
        };
        if !base.is_null()
            && BASE
                .compare_exchange(0, base as usize, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            // SAFETY: another thread's reservation is the one in use; this one was never handed out.
            unsafe { VirtualFree(base, 0, MEM_RELEASE) };
        }
    }

    /// The segment a block is in, `None` for a block of the system allocator.
    #[inline]
    pub(super) fn of(pointer: *mut u8) -> Option<usize> {
        let base = BASE.load(Ordering::Relaxed);
        let segment = (pointer as usize).wrapping_sub(base) / SEGMENT;
        (base != 0 && segment < SEGMENTS).then_some(segment)
    }

    /// `None` outside a scope, for a large block, and when no segment can be had.
    #[inline]
    pub(super) fn alloc(layout: Layout) -> Option<*mut u8> {
        if SCOPES.load(Ordering::Relaxed) == 0 || layout.size() > LARGEST {
            return None;
        }
        CURSOR.try_with(|cursor| bump(cursor, layout)).ok()?
    }

    fn bump(cursor: &Cell<Cursor>, layout: Layout) -> Option<*mut u8> {
        let mut now = cursor.get();
        let base = BASE.load(Ordering::Acquire);
        if now.depth == 0 || base == 0 || layout.align() > 4096 {
            return None;
        }
        let mut at = now.at.next_multiple_of(layout.align());
        if now.segment == SEGMENTS || at + layout.size() > SEGMENT {
            let segment = open(base)?;
            close(now);
            now.segment = segment;
            now.blocks = 0;
            at = 0;
        }
        now.at = at + layout.size();
        now.blocks += 1;
        cursor.set(now);
        Some((base + now.segment * SEGMENT + at) as *mut u8)
    }

    /// Grows the block this thread allocated last where it is, if its segment has the room.
    pub(super) fn grow(pointer: *mut u8, size: usize, new_size: usize) -> bool {
        CURSOR
            .try_with(|cursor| {
                let mut now = cursor.get();
                let base = BASE.load(Ordering::Relaxed);
                if now.segment == SEGMENTS || new_size > LARGEST {
                    return false;
                }
                let start = (pointer as usize).wrapping_sub(base + now.segment * SEGMENT);
                if start >= SEGMENT || start + size != now.at || start + new_size > SEGMENT {
                    return false;
                }
                now.at = start + new_size;
                cursor.set(now);
                true
            })
            .unwrap_or(false)
    }

    /// Takes a free segment and commits its memory.
    fn open(base: usize) -> Option<usize> {
        let segment = TAKEN.iter().position(|taken| {
            taken
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
        })?;
        // SAFETY: commits this segment's part of the reservation, which is only this thread's now.
        let memory = unsafe {
            VirtualAlloc(
                (base + segment * SEGMENT) as *const _,
                SEGMENT,
                MEM_COMMIT,
                PAGE_READWRITE,
            )
        };
        if memory.is_null() {
            TAKEN[segment].store(false, Ordering::Release);
            return None;
        }
        LIVE[segment].store(OPEN, Ordering::Relaxed);
        Some(segment)
    }

    /// The thread is done with its open segment, which from now on goes once its blocks are gone.
    fn close(cursor: Cursor) {
        if cursor.segment != SEGMENTS {
            free(cursor.segment, OPEN - cursor.blocks);
        }
    }

    /// Takes `count` off what the segment holds, and gives its memory back when that was the last of it.
    #[inline]
    pub(super) fn free(segment: usize, count: u32) {
        // Release: what other threads did to their blocks happened before the memory goes; Acquire below, once.
        if LIVE[segment].fetch_sub(count, Ordering::Release) == count {
            std::sync::atomic::fence(Ordering::Acquire);
            give_back(segment);
        }
    }

    #[cold]
    fn give_back(segment: usize) {
        let base = BASE.load(Ordering::Relaxed);
        // SAFETY: no block of the segment is left, and no thread takes it before `TAKEN` is cleared.
        unsafe { VirtualFree((base + segment * SEGMENT) as *mut _, SEGMENT, MEM_DECOMMIT) };
        TAKEN[segment].store(false, Ordering::Release);
    }

    pub(super) fn in_use() -> usize {
        TAKEN
            .iter()
            .filter(|taken| taken.load(Ordering::Relaxed))
            .count()
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use serde_json::Value;

    #[global_allocator]
    static ALLOCATOR: Alloc = Alloc;

    /// The tests share the segments, and each counts them.
    static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn alone() -> std::sync::MutexGuard<'static, ()> {
        ALONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn payload(members: usize) -> String {
        let members: Vec<Value> = (0..members)
            .map(|index| {
                serde_json::json!({
                    "user": {"id": index.to_string(), "username": format!("name {index}"), "bot": false},
                    "roles": ["1", "2", "3"],
                    "nick": null,
                })
            })
            .collect();
        serde_json::json!({ "members": members }).to_string()
    }

    fn in_segment<T: ?Sized>(block: *const T) -> bool {
        segments::of(block.cast::<u8>().cast_mut()).is_some()
    }

    #[test]
    fn a_large_tree_leaves_nothing_behind_once_it_is_dropped() {
        let _alone = alone();
        let text = payload(20_000);
        let tree: Value = scope_for(text.len(), || serde_json::from_str(&text).unwrap());
        assert!(segments_in_use() > 3, "{} segments", segments_in_use());
        assert_eq!(tree.to_string(), text);
        // What is copied out of the tree afterwards is on the heap, so it holds no segment.
        let kept: Vec<String> = tree["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|member| member["user"]["username"].as_str().unwrap().to_owned())
            .collect();
        assert!(kept.iter().all(|name| !in_segment(name.as_ptr())));
        std::thread::spawn(move || drop(tree)).join().unwrap();
        assert_eq!(segments_in_use(), 0);
        assert_eq!(kept[19_999], "name 19999");
    }

    #[test]
    fn a_small_payload_stays_on_the_heap() {
        let _alone = alone();
        let text = payload(3);
        let tree: Value = scope_for(text.len(), || serde_json::from_str(&text).unwrap());
        assert_eq!(segments_in_use(), 0);
        assert_eq!(tree["members"][2]["user"]["id"], "2");
    }

    #[test]
    fn a_block_that_lives_on_keeps_its_segment_and_can_grow_out_of_it() {
        let _alone = alone();
        let mut kept = scope(|| {
            let kept = vec![7u8; 100];
            drop(vec![1u8; 5_000]);
            kept
        });
        assert!(in_segment(kept.as_ptr()));
        assert_eq!(segments_in_use(), 1);
        kept.resize(4_000, 9);
        assert!(!in_segment(kept.as_ptr()));
        assert_eq!(segments_in_use(), 0);
        assert!(kept[..100].iter().all(|byte| *byte == 7));
        assert!(kept[100..].iter().all(|byte| *byte == 9));
    }

    #[test]
    fn the_last_block_grows_where_it_is_and_blocks_never_overlap() {
        let _alone = alone();
        scope(|| {
            let mut last: Vec<u8> = Vec::with_capacity(16);
            let start = last.as_ptr();
            last.extend_from_slice(&[3; 16]);
            last.reserve_exact(1_000);
            assert_eq!(last.as_ptr(), start);
            let next = Box::new([4u8; 64]);
            last.reserve_exact(10_000);
            assert_ne!(last.as_ptr(), start);
            last.resize(10_000, 5);
            assert!(next.iter().all(|byte| *byte == 4));
            assert!(last[..16].iter().all(|byte| *byte == 3));
            let zeroed = vec![0u64; 512];
            assert!(zeroed.iter().all(|word| *word == 0));
            assert_eq!(zeroed.as_ptr() as usize % 8, 0);
            // Larger than a segment hands out: the system's.
            let large = vec![1u8; 1 << 20];
            assert!(!in_segment(large.as_ptr()));
        });
        assert_eq!(segments_in_use(), 0);
    }

    #[test]
    fn threads_parse_and_free_each_others_trees() {
        let _alone = alone();
        let text = payload(2_000);
        let (send, receive) = std::sync::mpsc::channel::<Value>();
        let makers: Vec<_> = (0..4)
            .map(|_| {
                let (send, text) = (send.clone(), text.clone());
                std::thread::spawn(move || {
                    for _ in 0..8 {
                        let tree = scope_for(text.len(), || serde_json::from_str(&text).unwrap());
                        send.send(tree).unwrap();
                    }
                })
            })
            .collect();
        drop(send);
        let mut seen = 0;
        for tree in receive {
            assert_eq!(tree["members"][1_999]["user"]["username"], "name 1999");
            seen += 1;
        }
        for maker in makers {
            maker.join().unwrap();
        }
        assert_eq!(seen, 32);
        assert_eq!(segments_in_use(), 0);
    }
}
