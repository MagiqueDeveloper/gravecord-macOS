//! Small blocks, packed. The process heap serves them from buckets by size, and a quarter of what they
//! hold stays committed with nothing in it: the views allocate and free tens of thousands of small
//! blocks a frame between blocks the stores keep. Here a span of 16 KB holds blocks of one size, a new block goes to
//! the lowest span with room, so the high ones run empty, and an empty span serves any size next or goes back to the
//! system at the next [`release_empty`]. Blocks above [`LARGEST`] are the process heap's.

use std::alloc::Layout;
use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_DECOMMIT, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc,
    VirtualFree,
};
use windows_sys::Win32::System::Threading::{
    AcquireSRWLockExclusive, ReleaseSRWLockExclusive, SRWLOCK, SRWLOCK_INIT,
};

pub(crate) const LARGEST: usize = 2048;
const SPAN: usize = 16 * 1024;
/// A gigabyte of address space; past it the process heap serves small blocks too.
const SPANS: usize = 1 << 16;
const ROWS: usize = SPANS / 64;
const NONE: usize = usize::MAX;

const SIZES: [u16; 31] = [
    8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 192, 224, 256, 288, 320, 384, 448, 512, 576, 640,
    768, 896, 1024, 1168, 1360, 1632, 2048,
];

/// The class of a size in units of 8 bytes: the smallest that holds it.
const CLASS_OF: [u8; LARGEST / 8 + 1] = {
    let mut table = [0; LARGEST / 8 + 1];
    let (mut units, mut class) = (0, 0);
    while units < table.len() {
        if units * 8 > SIZES[class] as usize {
            class += 1;
        }
        table[units] = class as u8;
        units += 1;
    }
    table
};

/// What a span knows of its blocks. Guarded by the lock of the class that has the span.
#[derive(Clone, Copy)]
struct Span {
    /// The last block freed, counted from 1; a free block starts with the number of the one freed before it.
    free: u16,
    /// How many blocks were ever handed out: the memory past them was not touched yet.
    fresh: u16,
    live: u16,
}

/// The spans of a class that have room, and the blocks it handed out. Guarded by the class's lock.
struct Class {
    lowest: usize,
    with_room: usize,
    live: usize,
}

/// The spans no class has. Guarded by `POOL_LOCK`.
struct Pool {
    /// Bit per span: empty, its memory still committed.
    committed: [u64; ROWS],
    empty: usize,
    /// Bit per span: empty and given back. The spans from `used` on were never taken.
    returned: [u64; ROWS],
    given_back: usize,
    used: usize,
}

struct Guarded<T>(UnsafeCell<T>);

// SAFETY: every access is made under the lock named where the value is declared.
unsafe impl<T: Send> Sync for Guarded<T> {}

/// A slim lock of the system: it takes no memory, and a process that exits while another thread held it ends instead of
/// waiting forever.
struct Lock(UnsafeCell<SRWLOCK>);

// SAFETY: the system's functions are the only access.
unsafe impl Sync for Lock {}

struct Held<'a>(&'a Lock);

impl Lock {
    const fn new() -> Self {
        Self(UnsafeCell::new(SRWLOCK_INIT))
    }

    #[inline]
    fn hold(&self) -> Held<'_> {
        // SAFETY: an initialized lock that never moves, being in a static.
        unsafe { AcquireSRWLockExclusive(self.0.get()) };
        #[cfg(test)]
        tests::HOLDING.set(tests::HOLDING.get() + 1);
        Held(self)
    }
}

impl Drop for Held<'_> {
    #[inline]
    fn drop(&mut self) {
        #[cfg(test)]
        tests::HOLDING.set(tests::HOLDING.get() - 1);
        // SAFETY: held by this thread since `hold`.
        unsafe { ReleaseSRWLockExclusive(self.0.0.get()) };
    }
}

static BASE: AtomicUsize = AtomicUsize::new(0);
/// The class of each span; it changes only while the span has no block.
static CLASS: [AtomicU8; SPANS] = [const { AtomicU8::new(0) }; SPANS];
static LOCKS: [Lock; SIZES.len()] = [const { Lock::new() }; SIZES.len()];
static CLASSES: [Guarded<Class>; SIZES.len()] = [const {
    Guarded(UnsafeCell::new(Class {
        lowest: NONE,
        with_room: 0,
        live: 0,
    }))
}; SIZES.len()];
static TABLE: [Guarded<Span>; SPANS] = [const {
    Guarded(UnsafeCell::new(Span {
        free: 0,
        fresh: 0,
        live: 0,
    }))
}; SPANS];
/// Bit per span and class: the class has the span and the span has room. A row of all classes covers 64 spans, so a
/// process that uses few spans touches little of this. Guarded by the class's lock.
static ROOM: [[Guarded<u64>; SIZES.len()]; ROWS] =
    [const { [const { Guarded(UnsafeCell::new(0)) }; SIZES.len()] }; ROWS];
static POOL_LOCK: Lock = Lock::new();
static POOL: Guarded<Pool> = Guarded(UnsafeCell::new(Pool {
    committed: [0; ROWS],
    empty: 0,
    returned: [0; ROWS],
    given_back: 0,
    used: 0,
}));

/// The class for a layout, `None` when the process heap serves it.
#[inline]
fn class_for(layout: Layout) -> Option<usize> {
    let (size, align) = (layout.size(), layout.align());
    if size > LARGEST || align > 64 {
        return None;
    }
    let mut class = usize::from(CLASS_OF[size.div_ceil(8)]);
    // A span starts on a page, so its blocks are aligned to whatever divides their size.
    while !usize::from(SIZES[class]).is_multiple_of(align) {
        class += 1;
    }
    Some(class)
}

fn capacity(class: usize) -> u16 {
    (SPAN / usize::from(SIZES[class])) as u16
}

/// The span a block is in, `None` for a block of another allocator.
#[inline]
fn span_of(pointer: *mut u8) -> Option<usize> {
    let base = BASE.load(Ordering::Relaxed);
    let span = (pointer as usize).wrapping_sub(base) / SPAN;
    (base != 0 && span < SPANS).then_some(span)
}

#[inline]
pub(crate) fn alloc(layout: Layout) -> Option<*mut u8> {
    let class = class_for(layout)?;
    let _held = LOCKS[class].hold();
    // SAFETY: under the class's lock, which guards the class and the spans it has.
    unsafe {
        let state = &mut *CLASSES[class].0.get();
        if state.lowest == NONE {
            let span = take_span()?;
            *TABLE[span].0.get() = Span {
                free: 0,
                fresh: 0,
                live: 0,
            };
            CLASS[span].store(class as u8, Ordering::Relaxed);
            add_room(state, class, span);
        }
        let index = state.lowest;
        let span = &mut *TABLE[index].0.get();
        let start = BASE.load(Ordering::Relaxed) + index * SPAN;
        let size = usize::from(SIZES[class]);
        let block = if span.free == 0 {
            span.fresh += 1;
            (start + usize::from(span.fresh - 1) * size) as *mut u8
        } else {
            let block = (start + usize::from(span.free - 1) * size) as *mut u8;
            span.free = block.cast::<u16>().read();
            block
        };
        span.live += 1;
        state.live += 1;
        if span.live == capacity(class) {
            remove_room(state, class, index);
        }
        Some(block)
    }
}

/// Frees a block of [`alloc`]; `false` for a block that is not.
#[inline]
pub(crate) fn free(pointer: *mut u8) -> bool {
    let Some(index) = span_of(pointer) else {
        return false;
    };
    let class = usize::from(CLASS[index].load(Ordering::Relaxed));
    let _held = LOCKS[class].hold();
    // SAFETY: under the class's lock. The block is live, so the span is this class's, and nobody uses its bytes now.
    unsafe {
        let state = &mut *CLASSES[class].0.get();
        let span = &mut *TABLE[index].0.get();
        let offset = pointer as usize - BASE.load(Ordering::Relaxed) - index * SPAN;
        pointer.cast::<u16>().write(span.free);
        span.free = (offset / usize::from(SIZES[class])) as u16 + 1;
        if span.live == capacity(class) {
            add_room(state, class, index);
        }
        span.live -= 1;
        state.live -= 1;
        if span.live == 0 {
            remove_room(state, class, index);
            let _pool = POOL_LOCK.hold();
            let pool = &mut *POOL.0.get();
            pool.committed[index / 64] |= 1 << (index % 64);
            pool.empty += 1;
        }
    }
    true
}

/// Whether a block of [`alloc`] already has room for `layout` and would not fit a smaller class; `None` for a block that
/// is not from here.
#[inline]
pub(crate) fn fits(pointer: *mut u8, layout: Layout) -> Option<bool> {
    let index = span_of(pointer)?;
    Some(class_for(layout) == Some(usize::from(CLASS[index].load(Ordering::Relaxed))))
}

/// # Safety
/// The class's lock is held and `state` is its state.
unsafe fn add_room(state: &mut Class, class: usize, index: usize) {
    unsafe { *ROOM[index / 64][class].0.get() |= 1 << (index % 64) };
    state.with_room += 1;
    // `NONE` is above every index.
    state.lowest = state.lowest.min(index);
}

/// # Safety
/// The class's lock is held and `state` is its state.
unsafe fn remove_room(state: &mut Class, class: usize, index: usize) {
    unsafe { *ROOM[index / 64][class].0.get() &= !(1 << (index % 64)) };
    state.with_room -= 1;
    if state.lowest != index {
        return;
    }
    state.lowest = NONE;
    if state.with_room > 0 {
        // Nothing below the lowest has room, and something has.
        for (row, room) in ROOM.iter().enumerate().skip(index / 64) {
            let bits = unsafe { *room[class].0.get() };
            if bits != 0 {
                state.lowest = row * 64 + bits.trailing_zeros() as usize;
                break;
            }
        }
    }
}

fn lowest_bit(rows: &mut [u64; ROWS]) -> Option<usize> {
    let row = rows.iter().position(|bits| *bits != 0)?;
    let bit = rows[row].trailing_zeros() as usize;
    rows[row] &= rows[row] - 1;
    Some(row * 64 + bit)
}

/// An empty span with its memory committed: one that still is, else the lowest there is.
#[cold]
fn take_span() -> Option<usize> {
    let _held = POOL_LOCK.hold();
    // SAFETY: under the pool's lock.
    let pool = unsafe { &mut *POOL.0.get() };
    if pool.empty > 0 {
        pool.empty -= 1;
        return lowest_bit(&mut pool.committed);
    }
    let mut base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        // SAFETY: reserves address space at a place the system picks.
        base = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                SPAN * SPANS,
                MEM_RESERVE,
                PAGE_NOACCESS,
            )
        } as usize;
        if base == 0 {
            return None;
        }
        BASE.store(base, Ordering::Relaxed);
    }
    let span = if pool.given_back > 0 {
        pool.given_back -= 1;
        lowest_bit(&mut pool.returned)?
    } else if pool.used < SPANS {
        pool.used += 1;
        pool.used - 1
    } else {
        return None;
    };
    // SAFETY: commits a part of the reservation that nobody uses.
    let memory = unsafe {
        VirtualAlloc(
            (base + span * SPAN) as *const _,
            SPAN,
            MEM_COMMIT,
            PAGE_READWRITE,
        )
    };
    if memory.is_null() {
        pool.returned[span / 64] |= 1 << (span % 64);
        pool.given_back += 1;
        return None;
    }
    Some(span)
}

/// Gives the empty spans' memory back to the system. Every thread that allocates can need the pool's lock, and one that
/// waits for it does not get it between two calls in a row: the system's part is done with no lock held.
pub(crate) fn release_empty() {
    let mut from = 0;
    while let Some((row, spans)) = take_empty(from) {
        // No class and no other thread has these spans, neither as committed nor as given back.
        let mut left = spans;
        while left != 0 {
            let first = left.trailing_zeros();
            let count = (left >> first).trailing_ones();
            decommit(row * 64 + first as usize, count as usize);
            left &= !((u64::MAX >> (64 - count)) << first);
        }
        let _held = POOL_LOCK.hold();
        // SAFETY: under the pool's lock.
        let pool = unsafe { &mut *POOL.0.get() };
        pool.returned[row] |= spans;
        pool.given_back += spans.count_ones() as usize;
        from = row + 1;
    }
}

/// Takes the empty spans of the first row from `from` on that has some out of the pool: the row and a bit per span.
fn take_empty(from: usize) -> Option<(usize, u64)> {
    let _held = POOL_LOCK.hold();
    // SAFETY: under the pool's lock.
    let pool = unsafe { &mut *POOL.0.get() };
    let rows = from..pool.used.div_ceil(64);
    let row = rows.into_iter().find(|row| pool.committed[*row] != 0)?;
    let spans = std::mem::take(&mut pool.committed[row]);
    pool.empty -= spans.count_ones() as usize;
    Some((row, spans))
}

/// Gives the memory of `count` spans from `first` on back; the caller took them out of the pool.
fn decommit(first: usize, count: usize) {
    #[cfg(test)]
    tests::system_call();
    let start = BASE.load(Ordering::Relaxed) + first * SPAN;
    // SAFETY: the spans are empty and nobody else has them.
    unsafe { VirtualFree(start as *mut _, count * SPAN, MEM_DECOMMIT) };
}

/// Where the spans start, 0 before the first.
pub(crate) fn base() -> usize {
    BASE.load(Ordering::Relaxed)
}

/// Bytes committed, and bytes in blocks handed out.
pub(crate) fn usage() -> (usize, usize) {
    let spans = {
        let _held = POOL_LOCK.hold();
        // SAFETY: under the pool's lock.
        let pool = unsafe { &*POOL.0.get() };
        pool.used - pool.given_back
    };
    let live = (0..SIZES.len())
        .map(|class| {
            let _held = LOCKS[class].hold();
            // SAFETY: under the class's lock.
            unsafe { (*CLASSES[class].0.get()).live * usize::from(SIZES[class]) }
        })
        .sum();
    (spans * SPAN, live)
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// The locks this thread holds, and how often it gave memory back.
        pub(super) static HOLDING: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static GIVEN_BACK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) fn system_call() {
        assert_eq!(HOLDING.get(), 0, "another thread waits for the system");
        GIVEN_BACK.set(GIVEN_BACK.get() + 1);
    }

    fn layout(size: usize, align: usize) -> Layout {
        Layout::from_size_align(size, align).unwrap()
    }

    #[test]
    fn a_layout_gets_the_smallest_class_that_holds_and_aligns_it() {
        let size = |bytes, align| class_for(layout(bytes, align)).map(|class| SIZES[class]);
        assert_eq!(size(1, 1), Some(8));
        assert_eq!(size(8, 8), Some(8));
        assert_eq!(size(9, 8), Some(16));
        assert_eq!(size(24, 8), Some(24));
        assert_eq!(size(24, 16), Some(32));
        assert_eq!(size(65, 64), Some(128));
        assert_eq!(size(1025, 64), Some(2048));
        assert_eq!(size(2048, 8), Some(2048));
        assert_eq!(size(2049, 8), None);
        assert_eq!(size(64, 128), None);
        for bytes in 1..=LARGEST {
            let class = class_for(layout(bytes, 1)).unwrap();
            assert!(usize::from(SIZES[class]) >= bytes);
            assert!(class == 0 || usize::from(SIZES[class - 1]) < bytes);
        }
    }

    /// The other tests of this binary allocate from here too, so these use a size nothing else does, and enough of it.
    const RARE: usize = 1632;

    static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn new_blocks_fill_the_lowest_gaps_and_empty_spans_go_back() {
        let _alone = ALONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let of = layout(RARE, 8);
        let mut blocks: Vec<usize> = (0..20_000).map(|_| alloc(of).unwrap() as usize).collect();
        blocks.sort_unstable();
        assert!(blocks.windows(2).all(|pair| pair[1] - pair[0] >= RARE));
        let full = usage();
        assert!(full.1 >= 20_000 * RARE);
        // One block in fifty stays, so every fifth span has nine gaps and the others are empty. Two thousand new blocks
        // fill the gaps of the lowest 223 of those 400 spans and take no span of their own.
        let (kept, freed): (Vec<_>, Vec<_>) = blocks.iter().enumerate().partition(|(at, _)| at % 50 == 0);
        for (_, block) in &freed {
            assert!(free(**block as *mut u8));
        }
        let mut again: Vec<usize> = (0..2_000).map(|_| alloc(of).unwrap() as usize).collect();
        again.sort_unstable();
        assert!(again.last().unwrap() < freed[freed.len() * 3 / 5].1);
        release_empty();
        let packed = usage();
        assert!(packed.0 + (12 << 20) < full.0, "{packed:?} after {full:?}");
        for block in kept.into_iter().map(|(_, block)| *block).chain(again) {
            assert!(free(block as *mut u8));
        }
        assert!(!free(std::ptr::from_ref(&full).cast_mut().cast()));
    }

    /// `system_call` checks that no lock is held. Spans beside each other go back in one call, and hold blocks again.
    #[test]
    fn empty_spans_go_back_in_runs_with_no_lock_held() {
        let _alone = ALONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        release_empty();
        let of = layout(RARE, 8);
        let blocks: Vec<usize> = (0..20_000).map(|_| alloc(of).unwrap() as usize).collect();
        let full = usage();
        for block in &blocks {
            assert!(free(*block as *mut u8));
        }
        let before = GIVEN_BACK.get();
        release_empty();
        let calls = GIVEN_BACK.get() - before;
        let spans = 20_000 / usize::from(capacity(class_for(of).unwrap()));
        assert!((1..spans / 8).contains(&calls), "{calls} calls for {spans} spans");
        assert!(usage().0 + (24 << 20) < full.0);
        let again: Vec<usize> = (0..20_000).map(|_| alloc(of).unwrap() as usize).collect();
        for block in again {
            // SAFETY: a live block of `RARE` bytes.
            unsafe { std::ptr::write_bytes(block as *mut u8, 1, RARE) };
            assert!(free(block as *mut u8));
        }
    }

    #[test]
    fn blocks_keep_their_bytes_while_threads_allocate_resize_and_free() {
        let _alone = ALONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let (send, receive) = std::sync::mpsc::channel::<(u8, Vec<u8>)>();
        let threads: Vec<_> = (1..=6u8)
            .map(|seed| {
                let send = send.clone();
                std::thread::spawn(move || {
                    let mut state = u32::from(seed);
                    let mut held: Vec<Vec<u8>> = Vec::new();
                    for _ in 0..40_000 {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let size = 1 + (state >> 8) as usize % 2_600;
                        match state >> 28 {
                            0..8 => held.push(vec![seed; size]),
                            8..11 if !held.is_empty() => {
                                let at = size % held.len();
                                held[at].resize(size, seed);
                                held[at].shrink_to_fit();
                            }
                            11 => send.send((seed, vec![seed; size])).unwrap(),
                            _ if !held.is_empty() => {
                                let block = held.swap_remove(size % held.len());
                                assert!(block.iter().all(|byte| *byte == seed));
                            }
                            _ => {}
                        }
                        if size.is_multiple_of(997) {
                            release_empty();
                        }
                    }
                    assert!(held.iter().flatten().all(|byte| *byte == seed));
                })
            })
            .collect();
        drop(send);
        for (seed, block) in receive {
            assert!(block.iter().all(|byte| *byte == seed));
        }
        for thread in threads {
            thread.join().unwrap();
        }
        assert!(vec![0u8; 300].iter().all(|byte| *byte == 0));
    }
}
