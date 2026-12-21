//! A video file as it arrives, so playback starts before the whole file is in, as a media element does.
//!
//! One streamed `GET` fills the file from its first byte (with `Range: bytes=0-`, so the answer says whether the server
//! serves byte ranges). An MP4 whose `moov` box (its sample index) comes after its media data has that box fetched by a
//! second, ranged `GET` of the file's end as soon as the head shows where the media data ends. Readers wait for the
//! bytes they need; the store never holds more than the file (at most [`crate::video_vod::MAX_VIDEO_BYTES`]) and the
//! end piece (at most [`MAX_TAIL`]).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

/// The largest end piece fetched apart: a `moov` box past this waits for the front to reach it.
pub(crate) const MAX_TAIL: usize = 16 * 1024 * 1024;
/// Symphonia's MediaSourceStream::ignore_bytes seeks over a large
/// mdat except for one ring buffer, which it fills for possible rewinds.
/// Two buffers is the threshold for seeking, not how much it reads.
/// For a shorter mdat the front reaches the start of this tail within
/// one buffer of media. Nothing in this path fabricates sample bytes.
const TAIL_LEAD: usize = dc_voice::sound::STREAM_READ_AHEAD;
/// How long a fetch may wait for its answer or for the next piece of the body before it fails.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a waiting reader looks at its cancel flag when not explicitly woken via [`Source::wake`].
const WAIT_SLICE: Duration = Duration::from_millis(250);
/// Forward seeks within this distance of the active download cursor keep the existing stream rather than opening a
/// new ranged request.
const SEEK_RETARGET_THRESHOLD: usize = 256 * 1024;

/// A top-level box of an MP4 file: its type, where it starts, and its whole length with the header (`None`: it runs to
/// the end of the file).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TopBox {
    pub kind: [u8; 4],
    pub offset: usize,
    pub len: Option<usize>,
}

/// The top-level boxes whose headers lie in `bytes` (a piece of the file starting at file offset `base`), in order. It
/// stops at the first header not wholly in `bytes`, after a box that runs to the end of the file, and at anything that
/// is not a box header.
pub(crate) fn top_boxes(bytes: &[u8], base: usize, total: Option<usize>) -> Vec<TopBox> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while let Some(header) = bytes.get(at..at.saturating_add(8)) {
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let kind = [header[4], header[5], header[6], header[7]];
        if !kind.iter().all(|byte| byte.is_ascii_graphic() || *byte == b' ') {
            break;
        }
        let len = match size32 {
            0 => None,
            1 => {
                let Some(large) = bytes.get(at + 8..at + 16) else {
                    break;
                };
                let large = u64::from_be_bytes(large.try_into().unwrap_or_default());
                match usize::try_from(large) {
                    Ok(large) if large >= 16 => Some(large),
                    _ => break,
                }
            }
            size if size >= 8 => Some(size),
            _ => break,
        };
        let offset = base + at;
        if let (Some(len), Some(total)) = (len, total)
            && offset.saturating_add(len) > total
        {
            break;
        }
        out.push(TopBox { kind, offset, len });
        let Some(len) = len else {
            break;
        };
        at = at.saturating_add(len);
    }
    out
}

/// Where an MP4 file's sample index is, as far as its first bytes tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MoovPlace {
    /// More of the head is needed to know.
    Unknown,
    /// The `moov` box spans `offset..offset + len`.
    At { offset: usize, len: usize },
    /// The media data comes first and ends at `from`: the `moov` box is in `from..` (the file's end).
    After { from: usize },
    /// Not an MP4 file this reader can place (WebM, a fragmented MP4, a media box running to the end): it is read
    /// whole.
    Whole,
}

/// Places the `moov` box from the file's first bytes `head` (the whole file is `total` bytes, when known).
pub(crate) fn moov_place(head: &[u8], total: Option<usize>) -> MoovPlace {
    if head.len() < 8 {
        return MoovPlace::Unknown;
    }
    if crate::video_container::is_ebml(head) || head.get(4..8) != Some(b"ftyp") {
        return MoovPlace::Whole;
    }
    let mut end = 0usize;
    for top in top_boxes(head, 0, total) {
        match (&top.kind, top.len) {
            (b"moov", Some(len)) => return MoovPlace::At { offset: top.offset, len },
            (b"moov", None) => {
                return match total {
                    Some(total) => MoovPlace::At {
                        offset: top.offset,
                        len: total - top.offset,
                    },
                    None => MoovPlace::Whole,
                };
            }
            (b"moof", _) | (b"mdat", None) => return MoovPlace::Whole,
            (b"mdat", Some(len)) if top.offset + len > head.len() => {
                return MoovPlace::After {
                    from: top.offset + len,
                };
            }
            _ => {}
        }
        end = top.len.map_or(usize::MAX, |len| top.offset + len);
    }
    if total.is_some_and(|total| end >= total) {
        // Every box was seen and none was the index.
        return MoovPlace::Whole;
    }
    MoovPlace::Unknown
}

/// The bytes `start..=to` of the file's end to fetch apart, when the index is after the media data and that piece is
/// small enough. The piece starts [`TAIL_LEAD`] bytes before the index (the end of the media data that the sound's
/// demuxer reads on its way past it).
pub(crate) fn tail_range(place: MoovPlace, total: Option<usize>) -> Option<(usize, usize)> {
    let (MoovPlace::After { from }, Some(total)) = (place, total) else {
        return None;
    };
    (from < total && total - from <= MAX_TAIL).then(|| (from.saturating_sub(TAIL_LEAD), total - 1))
}

/// The sample index of a file, once it can be read.
pub(crate) enum Index {
    /// The file's head as a small file of its own: its `ftyp` box, an empty `mdat` box when the media data comes
    /// first, and its `moov` box. The file is `total` bytes when known; samples are read from the [`Source`] as they
    /// arrive.
    Moov { header: Vec<u8>, total: Option<usize> },
    /// Metadata before WebM/Matroska's first cluster. Frames follow in file order.
    Webm { header: Vec<u8>, total: Option<usize> },
    /// The whole file, including containers that need a complete index.
    Whole(Arc<Vec<u8>>),
}

fn insert_interval(have: &mut Vec<(usize, usize)>, start: usize, end: usize) {
    if start >= end {
        return;
    }
    let mut s = start;
    let mut e = end;
    let mut out = Vec::with_capacity(have.len() + 1);
    let mut inserted = false;
    for &(hs, he) in have.iter() {
        if he < s {
            out.push((hs, he));
        } else if e < hs {
            if !inserted {
                out.push((s, e));
                inserted = true;
            }
            out.push((hs, he));
        } else {
            s = s.min(hs);
            e = e.max(he);
        }
    }
    if !inserted {
        out.push((s, e));
    }
    *have = out;
}

fn next_gap(have: &[(usize, usize)], from: usize, total: usize) -> Option<(usize, usize)> {
    let find_from = |start: usize| -> Option<(usize, usize)> {
        let mut cursor = start;
        for &(hs, he) in have {
            if he <= cursor {
                continue;
            }
            if hs > cursor {
                return Some((cursor, hs.min(total) - 1));
            }
            cursor = he;
            if cursor >= total {
                return None;
            }
        }
        (cursor < total).then(|| (cursor, total - 1))
    };
    find_from(from).or_else(|| (from > 0).then(|| find_from(0)).flatten())
}

#[derive(Default)]
struct State {
    /// The file bytes. Grown sequentially while no forward range-seek has occurred; replaced by a zeroed buffer of
    /// `total` bytes on the first forward range-seek so disjoint ranges write in place without exceeding the file's
    /// size. Shared only once complete.
    front: Arc<Vec<u8>>,
    /// Sorted, merged `[start, end)` intervals of `front` that have actually been downloaded.
    have: Vec<(usize, usize)>,
    /// True once `front` was resized to `total` for a disjoint forward range-seek.
    sparse: bool,
    /// Where the active HTTP stream is currently writing.
    active_cursor: usize,
    /// Pending byte offset requested by a forward seek past the downloaded edge.
    seek_target: Option<usize>,
    /// The end piece fetched apart: where it starts in the file, and its bytes so far.
    tail: Option<(usize, Vec<u8>)>,
    tail_asked: bool,
    total: Option<usize>,
    /// The server answered the front's range (206).
    ranges: bool,
    complete: bool,
    failed: Option<String>,
    /// Nobody reads any more: the fetches stop.
    closed: bool,
    /// When the first byte of the front came in.
    first_byte: Option<std::time::Instant>,
    /// Counts [`Source::wake`] calls, so a reader that checked its cancel flag before a wake still sees it.
    woken: u64,
}

impl State {
    /// Length of the contiguous prefix starting at byte 0.
    fn prefix_len(&self) -> usize {
        if self.complete {
            return self.front.len();
        }
        if !self.sparse {
            return self.front.len();
        }
        self.have
            .first()
            .filter(|(start, _)| *start == 0)
            .map_or(0, |(_, end)| *end)
    }

    fn total_received(&self) -> usize {
        if self.complete {
            return self.front.len();
        }
        if !self.sparse {
            return self.front.len();
        }
        self.have.iter().map(|(s, e)| e - s).sum()
    }

    fn is_fully_covered(&self) -> bool {
        if self.complete {
            return true;
        }
        match self.total {
            Some(total) => {
                if !self.sparse {
                    self.front.len() >= total
                } else {
                    total == 0 || self.have.as_slice() == [(0, total)]
                }
            }
            None => !self.sparse,
        }
    }

    /// Whether `offset..offset + len` is in, and where: in the downloaded intervals of `front`, or in `tail`.
    fn has(&self, offset: usize, len: usize) -> bool {
        let end = offset.saturating_add(len);
        if self.complete {
            return end <= self.front.len();
        }
        if !self.sparse {
            if end <= self.front.len() {
                return true;
            }
        } else if self.have.iter().any(|&(s, e)| s <= offset && end <= e) {
            return true;
        }
        self.tail
            .as_ref()
            .is_some_and(|(start, bytes)| offset >= *start && end <= start + bytes.len())
    }

    fn slice(&self, offset: usize, len: usize) -> Option<&[u8]> {
        let end = offset.checked_add(len)?;
        if self.complete || !self.sparse {
            if let Some(bytes) = self.front.get(offset..end) {
                return Some(bytes);
            }
        } else if self.have.iter().any(|&(s, e)| s <= offset && end <= e)
            && let Some(bytes) = self.front.get(offset..end)
        {
            return Some(bytes);
        }
        let (start, bytes) = self.tail.as_ref()?;
        bytes.get(offset.checked_sub(*start)?..end - start)
    }

    /// The bytes in from `offset` on, up to the next gap.
    fn run_from(&self, offset: usize) -> &[u8] {
        if self.complete || !self.sparse {
            if let Some(bytes) = self.front.get(offset..)
                && !bytes.is_empty()
            {
                return bytes;
            }
        } else if let Some(&(_, end)) = self.have.iter().find(|&&(s, e)| s <= offset && offset < e)
            && let Some(bytes) = self.front.get(offset..end)
            && !bytes.is_empty()
        {
            return bytes;
        }
        match &self.tail {
            Some((start, bytes)) if offset >= *start => bytes.get(offset - start..).unwrap_or(&[]),
            _ => &[],
        }
    }

    fn past_end(&self, offset: usize) -> bool {
        match self.total {
            Some(total) => offset >= total,
            None => self.complete && offset >= self.front.len(),
        }
    }

    /// The head file of [`Index::Moov`] for the `moov` box at `offset..offset + len`.
    fn header(&self, offset: usize, len: usize, media_first: bool) -> Option<Vec<u8>> {
        let prefix = &self.front[..self.prefix_len()];
        let ftyp = top_boxes(prefix, 0, self.total)
            .into_iter()
            .next()
            .filter(|top| &top.kind == b"ftyp")?;
        let ftyp = prefix.get(..ftyp.len?)?;
        let moov = self.slice(offset, len)?;
        let mut header = Vec::with_capacity(ftyp.len() + 8 + moov.len());
        header.extend_from_slice(ftyp);
        if media_first {
            header.extend_from_slice(&8u32.to_be_bytes());
            header.extend_from_slice(b"mdat");
        }
        header.extend_from_slice(moov);
        Some(header)
    }

    fn index(&self) -> Option<Result<Index, String>> {
        let whole = || {
            self.complete
                .then(|| Ok(Index::Whole(Arc::clone(&self.front))))
        };
        if self.complete {
            // All of it is here: the track reads straight from the file.
            return whole();
        }
        let prefix = &self.front[..self.prefix_len()];
        if let Some(end) = crate::video_container::webm_header_end(prefix) {
            return Some(Ok(Index::Webm {
                header: prefix[..end].to_vec(),
                total: self.total,
            }));
        }

        match moov_place(prefix, self.total) {
            MoovPlace::At { offset, len } => {
                let media_first = top_boxes(prefix, 0, self.total)
                    .iter()
                    .take_while(|top| top.offset < offset)
                    .any(|top| &top.kind == b"mdat");
                if self.has(offset, len) {
                    let header = self.header(offset, len, media_first)?;
                    return Some(Ok(Index::Moov {
                        header,
                        total: self.total,
                    }));
                }
                whole()
            }
            MoovPlace::After { from } => {
                if let Some((start, bytes)) = &self.tail
                    && let Some(from_tail) = from.checked_sub(*start).and_then(|at| bytes.get(at..))
                {
                    for top in top_boxes(from_tail, from, self.total) {
                        if &top.kind == b"moov"
                            && let Some(len) =
                                top.len.or_else(|| self.total.map(|total| total - top.offset))
                            && self.has(top.offset, len)
                        {
                            let header = self.header(top.offset, len, true)?;
                            let total = self.total.or(Some(start + bytes.len()));
                            return Some(Ok(Index::Moov { header, total }));
                        }
                    }
                }
                whole()
            }
            MoovPlace::Whole | MoovPlace::Unknown => whole(),
        }
    }
}

/// A video file being fetched (or already in memory), read by the decoder and the sound while it arrives.
pub(crate) struct Source {
    state: Mutex<State>,
    grew: Condvar,
    seek_notify: tokio::sync::Notify,
    // The view may sample these while a decoder is waiting, converting a
    // packet or testing for cancellation. Never take the byte buffer lock
    // from the player lock. Only publish the Arc once the last byte is in.
    received: AtomicUsize,
    expected: AtomicUsize,
    sparse_flag: AtomicBool,
    completed: OnceLock<(std::time::Instant, Arc<Vec<u8>>)>,
}

/// Why a read gave up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ReadError {
    /// The reader's cancel flag was raised (a newer seek, or the player stopping).
    Cancelled,
    /// The download failed, or the bytes are past the file's end.
    Failed(String),
}

impl Source {
    fn with_state(state: State) -> Arc<Self> {
        let completed = OnceLock::new();
        if state.complete {
            let _ = completed.set((std::time::Instant::now(), Arc::clone(&state.front)));
        }
        Arc::new(Self {
            received: AtomicUsize::new(state.total_received()),
            expected: AtomicUsize::new(state.total.unwrap_or(0)),
            sparse_flag: AtomicBool::new(state.sparse),
            state: Mutex::new(state),
            grew: Condvar::new(),
            seek_notify: tokio::sync::Notify::new(),
            completed,
        })
    }

    /// A file already in memory.
    pub(crate) fn complete(bytes: Arc<Vec<u8>>) -> Arc<Self> {
        let total = bytes.len();
        let have = if total > 0 { vec![(0, total)] } else { Vec::new() };
        Self::with_state(State {
            front: bytes,
            have,
            total: Some(total),
            complete: true,
            first_byte: Some(std::time::Instant::now()),
            ..State::default()
        })
    }

    /// An empty file that [`fetch`] fills.
    pub(crate) fn pending() -> Arc<Self> {
        Self::with_state(State::default())
    }

    /// Wakes every waiting reader immediately, so it checks its cancel flag again (after a seek or a shutdown). Never
    /// call it with the player lock held.
    pub(crate) fn wake(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.woken = state.woken.wrapping_add(1);
        }
        self.grew.notify_all();
    }

    /// Stops the fetches and wakes every reader.
    pub(crate) fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
        }
        self.seek_notify.notify_one();
        self.grew.notify_all();
    }

    /// Redirects a Range-capable download to `offset` when those bytes are not in yet and lie well ahead of the
    /// active download cursor, without allocating beyond the file size.
    pub(crate) fn prioritize(&self, offset: usize) {
        let notify = if let Ok(mut state) = self.state.lock() {
            if !state.ranges || state.complete || state.closed {
                false
            } else if let Some(total) = state.total
                && offset < total
                && !state.has(offset, 1)
                && !(offset >= state.active_cursor
                    && offset - state.active_cursor < SEEK_RETARGET_THRESHOLD)
            {
                state.seek_target = Some(offset);
                true
            } else {
                false
            }
        } else {
            false
        };
        if notify {
            self.seek_notify.notify_one();
        }
    }

    /// [`Self::prioritize`] for the first byte of `offset..offset + len` that is not in yet: a read waiting on
    /// those bytes needs that one next, though the bytes before it may be in.
    pub(crate) fn prioritize_missing(&self, offset: usize, len: usize) {
        let missing = self.state.lock().ok().and_then(|state| {
            let run = state.run_from(offset).len();
            (run < len).then_some(offset + run)
        });
        if let Some(missing) = missing {
            self.prioritize(missing);
        }
    }

    pub(crate) fn is_sparse(&self) -> bool {
        self.sparse_flag.load(Ordering::Relaxed)
    }

    /// Sorted `[start, end)` byte intervals currently downloaded in the file buffer (excluding the disjoint moov tail).
    pub(crate) fn downloaded_ranges(&self) -> Vec<(usize, usize)> {
        if let Some((_, bytes)) = self.completed.get() {
            return if bytes.is_empty() {
                Vec::new()
            } else {
                vec![(0, bytes.len())]
            };
        }
        let Ok(state) = self.state.lock() else {
            return Vec::new();
        };
        if state.complete || !state.sparse {
            let len = state.front.len();
            if len == 0 {
                Vec::new()
            } else {
                vec![(0, len)]
            }
        } else {
            state.have.clone()
        }
    }

    fn is_closed(&self) -> bool {
        self.state.lock().map_or(true, |state| state.closed)
    }

    fn should_interrupt(&self) -> bool {
        self.state
            .lock()
            .map_or(true, |state| state.closed || state.seek_target.is_some())
    }

    async fn wait_seek_or_close(&self) {
        while !self.should_interrupt() {
            self.seek_notify.notified().await;
        }
    }

    fn next_range(&self) -> Option<(usize, usize)> {
        let mut state = self.state.lock().ok()?;
        if state.closed || state.complete || state.failed.is_some() {
            return None;
        }
        let total = state.total?;
        let from = state.seek_target.take().unwrap_or(0);
        let range = next_gap(&state.have, from, total)?;
        state.active_cursor = range.0;
        Some(range)
    }

    pub(crate) fn total(&self) -> Option<usize> {
        self.state.lock().ok().and_then(|state| state.total)
    }

    /// Approximate transfer progress for the view. Never includes a disjoint tail
    /// range (which may contain only the index), and never locks the download.
    pub(crate) fn progress(&self) -> (usize, Option<f32>) {
        let len = self.received.load(Ordering::Relaxed);
        let total = self.expected.load(Ordering::Relaxed);
        (
            len,
            (total > 0).then(|| len.min(total) as f32 / total as f32),
        )
    }

    /// The whole file, once it is in.
    pub(crate) fn whole(&self) -> Option<Arc<Vec<u8>>> {
        self.completed.get().map(|(_, bytes)| Arc::clone(bytes))
    }

    /// How much of the file the sound's demuxer scans for top-level boxes: through the index when the index comes
    /// before the media data (so opening the sound never waits for the media data's end), else the whole file.
    pub(crate) fn demux_len(&self) -> Option<usize> {
        let state = self.state.lock().ok()?;
        let prefix = &state.front[..state.prefix_len()];
        if !state.complete
            && let MoovPlace::At { offset, len } = moov_place(prefix, state.total)
        {
            return Some(offset + len);
        }
        state.total
    }

    /// When the whole file was in.
    pub(crate) fn completed_at(&self) -> Option<std::time::Instant> {
        self.completed.get().map(|(at, _)| *at)
    }

    /// Why the download failed, if it did.
    pub(crate) fn failure(&self) -> Option<String> {
        self.state.lock().ok().and_then(|state| state.failed.clone())
    }

    /// The whole file, waiting for the rest of it to arrive.
    pub(crate) fn whole_when_in(&self, cancel: &dyn Fn() -> bool) -> Result<Arc<Vec<u8>>, ReadError> {
        self.wait_for(cancel, |state| {
            state.complete.then(|| Ok(Arc::clone(&state.front)))
        })
    }

    pub(crate) fn first_byte(&self) -> Option<std::time::Instant> {
        self.state.lock().ok().and_then(|state| state.first_byte)
    }

    /// Waits until `ready` says the state holds what is wanted (or the fetch failed, the source closed, or `cancel`).
    fn wait_for<T>(
        &self,
        cancel: &dyn Fn() -> bool,
        mut ready: impl FnMut(&State) -> Option<Result<T, ReadError>>,
    ) -> Result<T, ReadError> {
        let poisoned = || ReadError::Failed("video source lock poisoned".to_owned());
        // Ready data wins over cancellation. On a miss recheck the bytes
        // after calling out, so an arrival during cancellation cannot be lost.
        // A wake that came after the cancel check checks it again.
        let mut checked = None;
        loop {
            let state = self.state.lock().map_err(|_| poisoned())?;
            if let Some(result) = ready(&state) {
                return result;
            }
            if let Some(reason) = &state.failed {
                return Err(ReadError::Failed(reason.clone()));
            }
            if state.closed {
                return Err(ReadError::Cancelled);
            }
            if checked != Some(state.woken) {
                let woken = state.woken;
                drop(state);
                if cancel() {
                    return Err(ReadError::Cancelled);
                }
                checked = Some(woken);
                continue;
            }
            drop(
                self.grew
                    .wait_timeout(state, WAIT_SLICE)
                    .map_err(|_| poisoned())?,
            );
            checked = None;
        }
    }

    /// The sample index, once enough of the file is in to read it.
    pub(crate) fn index(&self, cancel: &dyn Fn() -> bool) -> Result<Index, ReadError> {
        self.wait_for(cancel, |state| {
            state
                .index()
                .map(|result| result.map_err(ReadError::Failed))
        })
    }

    /// Inspect the contiguous prefix under the source lock. Like read(),
    /// the callback only parses bytes. It must never acquire the player lock.
    pub(crate) fn scan_front<T>(
        &self,
        cancel: &dyn Fn() -> bool,
        mut inspect: impl FnMut(&[u8], bool) -> Option<T>,
    ) -> Result<T, ReadError> {
        self.wait_for(cancel, |state| {
            let prefix = &state.front[..state.prefix_len()];
            inspect(prefix, state.complete).map(Ok)
        })
    }

    /// Non-blocking inspection of the currently downloaded contiguous prefix (for updating the buffered-bar index
    /// while the decode ring is full without waiting on the network).
    pub(crate) fn scan_front_now<T>(&self, inspect: impl FnOnce(&[u8], bool) -> T) -> Option<T> {
        let state = self.state.lock().ok()?;
        let prefix = &state.front[..state.prefix_len()];
        Some(inspect(prefix, state.complete))
    }

    /// Runs `read` on the file's bytes `offset..offset + len` once they are in.
    pub(crate) fn read<T>(
        &self,
        offset: usize,
        len: usize,
        cancel: &dyn Fn() -> bool,
        read: impl FnOnce(&[u8]) -> T,
    ) -> Result<T, ReadError> {
        let mut read = Some(read);
        self.wait_for(cancel, |state| {
            if state.has(offset, len) {
                let bytes = state.slice(offset, len)?;
                return read.take().map(|read| Ok(read(bytes)));
            }
            state.past_end(offset.saturating_add(len).saturating_sub(1)).then(|| {
                Err(ReadError::Failed("sample outside file".to_owned()))
            })
        })
    }

    /// Copies up to `buf.len()` bytes from `offset` into `buf` once at least one is in; 0 at the file's end.
    pub(crate) fn read_some(
        &self,
        offset: usize,
        buf: &mut [u8],
        cancel: &dyn Fn() -> bool,
    ) -> Result<usize, ReadError> {
        self.wait_for(cancel, |state| {
            let run = state.run_from(offset);
            if !run.is_empty() {
                let count = run.len().min(buf.len());
                buf[..count].copy_from_slice(&run[..count]);
                return Some(Ok(count));
            }
            state.past_end(offset).then_some(Ok(0))
        })
    }

    // The fetch's side.

    /// The front's answer arrived: `false` stops its body.
    fn front_head(&self, head: &dc_http::download::Head, max: usize) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.closed {
            return false;
        }
        if head.start != 0 {
            state.failed = Some("video answer does not start at the file's start".to_owned());
            drop(state);
            self.grew.notify_all();
            return false;
        }
        let total = head.total.and_then(|total| usize::try_from(total).ok());
        state.total = total;
        self.expected.store(total.unwrap_or(0), Ordering::Relaxed);
        state.ranges = head.partial;
        if let Some(front) = Arc::get_mut(&mut state.front) {
            front.reserve_exact(total.unwrap_or(0).min(max));
        }
        true
    }

    /// A piece of the front arrived. Returns whether the body goes on, and the end piece to fetch apart when this piece
    /// showed that the index comes after the media data.
    fn front_piece(&self, piece: &[u8]) -> (bool, Option<(usize, usize)>) {
        let Ok(mut state) = self.state.lock() else {
            return (false, None);
        };
        if state.closed {
            return (false, None);
        }
        if state.first_byte.is_none() {
            state.first_byte = Some(std::time::Instant::now());
        }
        let Some(front) = Arc::get_mut(&mut state.front) else {
            state.failed = Some("video buffer shared while it is fetched".to_owned());
            return (false, None);
        };
        let start = front.len();
        front.extend_from_slice(piece);
        let end = front.len();
        insert_interval(&mut state.have, start, end);
        state.active_cursor = end;
        self.received.store(state.total_received(), Ordering::Relaxed);
        let mut tail = None;
        if !state.tail_asked && state.ranges {
            let prefix = &state.front[..state.prefix_len()];
            let place = moov_place(prefix, state.total);
            if place != MoovPlace::Unknown {
                state.tail_asked = true;
                tail = tail_range(place, state.total);
                if let Some((from, to)) = tail {
                    state.tail = Some((from, Vec::with_capacity(to + 1 - from)));
                }
            }
        }
        drop(state);
        self.grew.notify_all();
        (true, tail)
    }

    fn range_head(&self, head: &dc_http::download::Head, from: usize) -> bool {
        let Ok(state) = self.state.lock() else {
            return false;
        };
        head.partial && head.start as usize == from && !state.closed && !state.complete
    }

    /// Stops asking for ranges: where the in-order rest starts (the end of the downloaded start) and the file's
    /// length, or `None` when nothing is left to fetch.
    fn stop_ranges(&self) -> Option<(usize, usize)> {
        let mut state = self.state.lock().ok()?;
        state.ranges = false;
        state.seek_target = None;
        if state.closed || state.complete || state.failed.is_some() {
            return None;
        }
        let from = state.prefix_len();
        state.active_cursor = from;
        Some((from, state.total?))
    }

    /// The answer to the in-order rest from `from`: where its body starts in the file, for a 206 from `from` or the
    /// whole file (200); `None` drops it.
    fn resume_head(&self, head: &dc_http::download::Head, from: usize) -> Option<usize> {
        let state = self.state.lock().ok()?;
        if state.closed || state.complete {
            return None;
        }
        let start = usize::try_from(head.start).ok()?;
        ((head.partial && start == from) || (!head.partial && start == 0)).then_some(start)
    }

    fn range_piece(&self, offset: usize, piece: &[u8]) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.closed || state.complete {
            return false;
        }
        let Some(total) = state.total else {
            return false;
        };
        let Some(end) = offset.checked_add(piece.len()) else {
            return false;
        };
        if end > total {
            return false;
        }
        let became_sparse = {
            let was_sparse = state.sparse;
            let Some(front) = Arc::get_mut(&mut state.front) else {
                state.failed = Some("video buffer shared while it is fetched".to_owned());
                return false;
            };
            if !was_sparse && offset == front.len() {
                front.extend_from_slice(piece);
                false
            } else {
                if !was_sparse {
                    // A zeroed allocation leaves the pages not written yet uncommitted, where filling the reserved
                    // room with zeros would touch the whole file's size at once.
                    let mut whole = vec![0u8; total];
                    let kept = front.len().min(total);
                    whole[..kept].copy_from_slice(&front[..kept]);
                    *front = whole;
                }
                front[offset..end].copy_from_slice(piece);
                !was_sparse
            }
        };
        if became_sparse {
            state.sparse = true;
            self.sparse_flag.store(true, Ordering::Release);
        }
        insert_interval(&mut state.have, offset, end);
        state.active_cursor = end;
        self.received.store(state.total_received(), Ordering::Relaxed);
        drop(state);
        self.grew.notify_all();
        true
    }

    fn front_done(&self, result: Result<(), String>) {
        if let Ok(mut state) = self.state.lock() {
            match result {
                Ok(()) if state.closed => {}
                Ok(()) => {
                    if state.is_fully_covered() {
                        let len = state.front.len();
                        state.total = Some(len);
                        state.complete = true;
                        state.sparse = false;
                        self.sparse_flag.store(false, Ordering::Release);
                        if len > 0 {
                            state.have = vec![(0, len)];
                        }
                        self.received.store(len, Ordering::Relaxed);
                        self.expected.store(len, Ordering::Relaxed);
                        let _ = self
                            .completed
                            .set((std::time::Instant::now(), Arc::clone(&state.front)));
                        // The end piece is in the front now.
                        state.tail = None;
                    } else {
                        state.failed = Some("video download ended early".to_owned());
                    }
                }
                Err(reason) => {
                    if !state.closed {
                        state.failed = Some(reason);
                    }
                }
            }
        }
        self.grew.notify_all();
    }

    /// The end piece's answer: only a 206 from `from` is kept; anything else drops the piece and leaves the index to
    /// the front.
    fn tail_head(&self, head: &dc_http::download::Head, from: usize) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let usable = head.partial && head.start as usize == from && !state.closed && !state.complete;
        if !usable {
            state.tail = None;
        }
        usable
    }

    fn tail_piece(&self, piece: &[u8]) -> bool {
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        if state.closed || state.complete {
            return false;
        }
        let Some((_, bytes)) = state.tail.as_mut() else {
            return false;
        };
        bytes.extend_from_slice(piece);
        drop(state);
        self.grew.notify_all();
        true
    }

    fn tail_failed(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.tail = None;
        }
        self.grew.notify_all();
    }
}

/// A blocking reader of a [`Source`] for decoders that take `Read + Seek` (the sound's).
pub(crate) struct Reader {
    source: Arc<Source>,
    pos: u64,
    cancel: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Reader {
    pub(crate) fn new(source: Arc<Source>, cancel: Arc<dyn Fn() -> bool + Send + Sync>) -> Self {
        Self {
            source,
            pos: 0,
            cancel,
        }
    }
}

impl std::io::Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let offset = usize::try_from(self.pos).map_err(std::io::Error::other)?;
        let cancel = Arc::clone(&self.cancel);
        match self.source.read_some(offset, buf, &*cancel) {
            Ok(count) => {
                self.pos += count as u64;
                Ok(count)
            }
            // Not `Interrupted`: readers retry that kind, and a cancelled read has to end the decode.
            Err(ReadError::Cancelled) => Err(std::io::Error::other("video read cancelled")),
            Err(ReadError::Failed(reason)) => Err(std::io::Error::other(reason)),
        }
    }
}

impl std::io::Seek for Reader {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let total = self.source.total().map(|total| total as i128);
        let next = match to {
            std::io::SeekFrom::Start(at) => i128::from(at),
            std::io::SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
            std::io::SeekFrom::End(delta) => match total {
                Some(total) => total + i128::from(delta),
                None => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "video length not known yet",
                    ));
                }
            },
        };
        self.pos = u64::try_from(next.max(0)).unwrap_or(0);
        Ok(self.pos)
    }
}

fn runtime() -> Option<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<Option<tokio::runtime::Runtime>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("dc-video-fetch")
                .enable_all()
                .build()
                .ok()
        })
        .as_ref()
}

fn failure_text(failure: dc_http::download::Failure) -> String {
    match failure {
        dc_http::download::Failure::Status(code) => format!("HTTP {code}"),
        dc_http::download::Failure::TooLarge => "video exceeds 100 MiB size limit".to_owned(),
        other => other.to_string(),
    }
}

fn fetch_options(max: usize) -> dc_http::download::Fetch {
    dc_http::download::Fetch {
        max_bytes: max,
        timeout: None,
        redirects: 5,
        https_redirects: true,
    }
}

/// Starts fetching `url` into `source` on the video fetch runtime: the front at once, the end piece when the head
/// shows it is needed. `max` caps the file's size.
pub(crate) fn fetch(url: &str, source: &Arc<Source>, max: usize) -> Result<(), String> {
    if url.is_empty() {
        return Err("empty video URL".to_owned());
    }
    let local_test = cfg!(test) && url.starts_with("http://127.0.0.1:");
    if !url.starts_with("https://") && !local_test {
        return Err("refusing non-HTTPS video URL".to_owned());
    }
    let runtime = runtime().ok_or("no HTTP runtime")?;
    let url = url.to_owned();
    let source = Arc::clone(source);
    runtime.spawn(async move {
        let result = front(&url, &source, max).await;
        source.front_done(result);
    });
    Ok(())
}

async fn front(url: &str, source: &Arc<Source>, max: usize) -> Result<(), String> {
    let mut tails = Vec::new();
    let initial = dc_http::download::stream(
        url,
        fetch_options(max),
        Some((0, None)),
        IDLE_TIMEOUT,
        |head| source.front_head(head, max),
        |piece| {
            let (more, tail) = source.front_piece(piece);
            if let Some((from, to)) = tail {
                let url = url.to_owned();
                let source = Arc::clone(source);
                tails.push(tokio::spawn(async move {
                    end_piece(&url, &source, from, to).await;
                }));
            }
            more
        },
    );
    let interrupted = tokio::select! {
        res = initial => {
            if let Err(err) = res {
                for tail in tails {
                    tail.abort();
                }
                return Err(failure_text(err));
            }
            false
        }
        () = source.wait_seek_or_close() => true,
    };
    let mut result = Ok(());
    if interrupted {
        let mut refused = false;
        while !source.is_closed() {
            let Some((from, to)) = source.next_range() else {
                break;
            };
            let mut cursor = from;
            let expected_len = to + 1 - from;
            let ranged = dc_http::download::stream(
                url,
                fetch_options(expected_len),
                Some((from as u64, Some(to as u64))),
                IDLE_TIMEOUT,
                |head| source.range_head(head, from),
                |piece| {
                    let ok = source.range_piece(cursor, piece);
                    cursor += piece.len();
                    ok
                },
            );
            tokio::select! {
                res = ranged => {
                    if res.is_err() || (cursor <= to && !source.is_closed()) {
                        refused = true;
                        break;
                    }
                }
                () = source.wait_seek_or_close() => {}
            }
        }
        if refused {
            // A range that failed, or was answered with the whole file: the rest comes in order.
            tokio::select! {
                res = in_order(url, source) => result = res,
                () = source.wait_seek_or_close() => {}
            }
        }
    }
    for tail in tails {
        tail.abort();
    }
    result
}

/// After a range failed: stops asking for ranges and fetches the rest of the file in order from the end of its
/// downloaded start, keeping only what is past it when the server answers with the whole file.
async fn in_order(url: &str, source: &Arc<Source>) -> Result<(), String> {
    let Some((from, total)) = source.stop_ranges() else {
        return Ok(());
    };
    // Where the next piece of the body goes in the file (`usize::MAX` until the answer is known to be usable).
    let at = AtomicUsize::new(usize::MAX);
    dc_http::download::stream(
        url,
        fetch_options(total),
        Some((from as u64, None)),
        IDLE_TIMEOUT,
        |head| {
            let start = source.resume_head(head, from);
            at.store(start.unwrap_or(usize::MAX), Ordering::Relaxed);
            start.is_some()
        },
        |piece| {
            let offset = at.load(Ordering::Relaxed);
            if offset == usize::MAX {
                return false;
            }
            at.store(offset + piece.len(), Ordering::Relaxed);
            let skip = from.saturating_sub(offset).min(piece.len());
            skip == piece.len() || source.range_piece(offset + skip, &piece[skip..])
        },
    )
    .await
    .map_err(failure_text)
}

async fn end_piece(url: &str, source: &Arc<Source>, from: usize, to: usize) {
    let result = dc_http::download::stream(
        url,
        fetch_options(MAX_TAIL + TAIL_LEAD),
        Some((from as u64, Some(to as u64))),
        IDLE_TIMEOUT,
        |head| source.tail_head(head, from),
        |piece| source.tail_piece(piece),
    )
    .await;
    if result.is_err() {
        source.tail_failed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_progress_never_waits_for_the_downloader_or_counts_the_index_twice() {
        let source = Source::pending();
        assert_eq!(source.progress(), (0, None));
        source.front_head(&ranged_head(20), 20);
        source.front_piece(&[0; 5]);
        let mut state = source.state.lock().unwrap();
        state.tail = Some((18, vec![0; 2]));
        assert_eq!(source.progress(), (5, Some(0.25)));
        drop(state);
        source.front_piece(&[0; 15]);
        source.front_done(Ok(()));
        assert_eq!(source.progress(), (20, Some(1.0)));
        assert!(source.completed_at().is_some());
    }

    #[test]
    fn an_empty_download_checks_playback_without_the_source_lock() {
        let source = Source::pending();
        let result = source.index(&|| {
            assert!(
                source.state.try_lock().is_ok(),
                "cancel must run outside the file mutex"
            );
            true
        });
        assert!(matches!(result, Err(ReadError::Cancelled)));
    }

    #[test]
    fn bytes_arriving_during_the_cancel_check_are_not_lost() {
        let source = Source::pending();
        let count = std::cell::Cell::new(0);
        let data = source
            .read(
                0,
                3,
                &|| {
                    count.set(count.get() + 1);
                    assert!(source.state.try_lock().is_ok());
                    source.front_piece(b"abc");
                    false
                },
                <[u8]>::to_vec,
            )
            .unwrap();
        assert_eq!(data, b"abc");
        assert_eq!(count.get(), 1);
        assert!(source.whole().is_none());
        source.front_done(Ok(()));
        let bytes = source.whole().unwrap();
        assert_eq!(&*bytes, b"abc");
        assert!(Arc::ptr_eq(&bytes, &source.state.lock().unwrap().front));
        assert!(source.completed_at().is_some());
    }

    fn top(kind: &[u8; 4], payload: usize) -> Vec<u8> {
        let mut out = ((payload + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.resize(payload + 8, 0xAB);
        out
    }

    /// `ftyp`, then `moov` and `mdat` in the given order.
    fn file(moov_first: bool) -> (Vec<u8>, usize, usize) {
        let ftyp = top(b"ftyp", 16);
        let moov = top(b"moov", 300);
        let mdat = top(b"mdat", TAIL_LEAD + 5000);
        let mut out = ftyp.clone();
        if moov_first {
            out.extend_from_slice(&moov);
            out.extend_from_slice(&mdat);
            (out, ftyp.len(), moov.len())
        } else {
            out.extend_from_slice(&mdat);
            out.extend_from_slice(&moov);
            (out, ftyp.len() + mdat.len(), moov.len())
        }
    }

    #[test]
    fn a_faststart_file_places_its_index_from_the_head() {
        let (bytes, moov_at, moov_len) = file(true);
        let total = Some(bytes.len());
        assert_eq!(moov_place(&bytes[..4], total), MoovPlace::Unknown);
        assert_eq!(moov_place(&bytes[..30], total), MoovPlace::Unknown);
        assert_eq!(
            moov_place(&bytes[..moov_at + 8], total),
            MoovPlace::At {
                offset: moov_at,
                len: moov_len
            }
        );
        assert_eq!(tail_range(moov_place(&bytes, total), total), None);
        // The sound's demuxer stops scanning at the index's end, never reaching for the media data's end.
        let source = Source::pending();
        source.front_head(
            &dc_http::download::Head {
                partial: true,
                start: 0,
                total: total.map(|total| total as u64),
                content_type: String::new(),
            },
            usize::MAX,
        );
        source.front_piece(&bytes[..moov_at + moov_len + 100]);
        assert_eq!(source.demux_len(), Some(moov_at + moov_len));
        source.front_piece(&bytes[moov_at + moov_len + 100..]);
        source.front_done(Ok(()));
        assert_eq!(source.demux_len(), total);
        assert!(source.completed_at().is_some());
    }

    #[test]
    fn an_index_after_the_media_asks_for_the_files_end_only() {
        let (bytes, moov_at, _) = file(false);
        let total = Some(bytes.len());
        // The `mdat` header is enough: the index starts where the media data ends.
        let place = moov_place(&bytes[..24 + 8], total);
        assert_eq!(place, MoovPlace::After { from: moov_at });
        // The piece starts early enough to hold the media data's end that the sound's demuxer reads.
        assert_eq!(
            tail_range(place, total),
            Some((moov_at - TAIL_LEAD, bytes.len() - 1))
        );
        // Without the length the end cannot be asked for.
        assert_eq!(tail_range(place, None), None);
        // An end piece past the cap is left to the front.
        let far = MoovPlace::After { from: 10 };
        assert_eq!(tail_range(far, Some(10 + MAX_TAIL + 1)), None);
        // Once the front holds it all, the index is found in place.
        assert_eq!(
            moov_place(&bytes, total),
            MoovPlace::At {
                offset: moov_at,
                len: 308
            }
        );
        // The sound's demuxer scans the whole file: the end piece holds what it reads of the media data.
        let source = Source::pending();
        let head = dc_http::download::Head {
            partial: true,
            start: 0,
            total: total.map(|total| total as u64),
            content_type: String::new(),
        };
        source.front_head(&head, usize::MAX);
        source.front_piece(&bytes[..40]);
        assert_eq!(source.demux_len(), total);
    }

    #[test]
    fn webm_fragments_and_open_ended_media_are_read_whole() {
        assert_eq!(
            moov_place(&[0x1A, 0x45, 0xDF, 0xA3, 0, 0, 0, 0], None),
            MoovPlace::Whole
        );
        let mut fragmented = top(b"ftyp", 16);
        fragmented.extend_from_slice(&top(b"moof", 40));
        assert_eq!(moov_place(&fragmented, None), MoovPlace::Whole);
        let mut open = top(b"ftyp", 16);
        open.extend_from_slice(&[0, 0, 0, 0]);
        open.extend_from_slice(b"mdat");
        assert_eq!(moov_place(&open, None), MoovPlace::Whole);
        let mut no_index = top(b"ftyp", 16);
        no_index.extend_from_slice(&top(b"free", 4));
        assert_eq!(
            moov_place(&no_index, Some(no_index.len())),
            MoovPlace::Whole
        );
    }

    #[test]
    fn a_64_bit_box_length_is_read() {
        let mut bytes = top(b"ftyp", 16);
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(b"mdat");
        bytes.extend_from_slice(&(1_000_000u64).to_be_bytes());
        let total = Some(24 + 1_000_000 + 100);
        assert_eq!(
            moov_place(&bytes, total),
            MoovPlace::After {
                from: 24 + 1_000_000
            }
        );
        // A length past the announced file is not a box.
        assert!(top_boxes(&bytes, 0, Some(100)).len() == 1);
    }

    #[test]
    fn webm_index_is_available_before_download_and_never_copies_the_body() {
        let file = include_bytes!("../../tests/fixtures/vp9_clip.webm").as_slice();
        let end = crate::video_container::webm_header_end(file).unwrap();
        for ranges in [false, true] {
            let source = Source::pending();
            let head = dc_http::download::Head {
                partial: ranges,
                ..ranged_head(file.len())
            };
            assert!(source.front_head(&head, usize::MAX));
            assert_eq!(source.front_piece(&file[..end]), (true, None));
            assert!(matches!(source.index(&|| true), Err(ReadError::Cancelled)));
            assert_eq!(source.front_piece(&file[end..file.len() - 1]), (true, None));
            let Ok(Index::Webm { header, total }) = source.index(&|| true) else {
                panic!("missing WebM header")
            };
            assert_eq!(header, &file[..end]);
            assert_eq!(total, Some(file.len()));
            assert!(source.whole().is_none());
            // A cancelled seek can inspect playback state while a new packet is missing.
            let read = source.scan_front(
                &|| {
                    assert!(source.state.try_lock().is_ok());
                    true
                },
                |_, _| None::<()>,
            );
            assert_eq!(read, Err(ReadError::Cancelled));
            assert_eq!(source.front_piece(&file[file.len() - 1..]), (true, None));
            source.front_done(Ok(()));
            assert!(matches!(source.index(&|| true), Ok(Index::Whole(_))));
            assert_eq!(source.whole().unwrap().as_slice(), file);
        }
    }

    #[test]
    fn reads_wait_for_their_bytes_and_see_the_end_piece() {
        let (bytes, moov_at, moov_len) = file(false);
        let source = Source::pending();
        let head = dc_http::download::Head {
            partial: true,
            start: 0,
            total: Some(bytes.len() as u64),
            content_type: String::new(),
        };
        assert!(source.front_head(&head, usize::MAX));
        let (more, tail) = source.front_piece(&bytes[..40]);
        assert!(more);
        let start = moov_at - TAIL_LEAD;
        assert_eq!(tail, Some((start, bytes.len() - 1)));
        let never = || false;
        // The index is not there yet; a cancelled wait says so.
        assert_eq!(
            source.index(&|| true).err(),
            Some(ReadError::Cancelled)
        );
        let tail_head = dc_http::download::Head {
            start: start as u64,
            ..head.clone()
        };
        assert!(source.tail_head(&tail_head, start));
        assert!(source.tail_piece(&bytes[start..]));
        match source.index(&never) {
            Ok(Index::Moov { header, total }) => {
                // `ftyp`, an empty `mdat`, then the `moov` box from the end piece.
                assert_eq!(header[..24], bytes[..24]);
                assert_eq!(&header[24..32], &[0, 0, 0, 8, b'm', b'd', b'a', b't']);
                assert_eq!(header[32..], bytes[moov_at..moov_at + moov_len]);
                assert_eq!(total, Some(bytes.len()));
            }
            _ => panic!("the index is in the end piece"),
        }
        // A sample in the media data waits for the front, on another thread.
        let reader = Arc::clone(&source);
        let waiter = std::thread::spawn(move || reader.read(100, 50, &|| false, <[u8]>::to_vec));
        std::thread::sleep(Duration::from_millis(60));
        assert!(!waiter.is_finished());
        source.front_piece(&bytes[40..]);
        source.front_done(Ok(()));
        assert_eq!(waiter.join().unwrap(), Ok(bytes[100..150].to_vec()));
        assert_eq!(source.whole().as_deref(), Some(&bytes));
        // Past the end is an error, not a wait.
        assert!(matches!(
            source.read(bytes.len(), 1, &never, |_| ()),
            Err(ReadError::Failed(_))
        ));
    }

    #[test]
    fn a_server_without_ranges_gets_no_end_request_and_a_200_end_answer_is_dropped() {
        let (bytes, moov_at, _) = file(false);
        let source = Source::pending();
        let head = dc_http::download::Head {
            partial: false,
            start: 0,
            total: Some(bytes.len() as u64),
            content_type: String::new(),
        };
        assert!(source.front_head(&head, usize::MAX));
        assert_eq!(source.front_piece(&bytes[..40]).1, None);

        let ranged = Source::pending();
        assert!(ranged.front_head(
            &dc_http::download::Head {
                partial: true,
                ..head.clone()
            },
            usize::MAX
        ));
        assert!(ranged.front_piece(&bytes[..40]).1.is_some());
        // The end answer came back whole: the piece is dropped, the front goes on.
        assert!(!ranged.tail_head(&head, moov_at));
        ranged.front_piece(&bytes[40..]);
        ranged.front_done(Ok(()));
        assert!(matches!(ranged.index(&|| false), Ok(Index::Whole(_))));
    }

    #[test]
    fn the_blocking_reader_reads_seeks_and_ends() {
        use std::io::{Read, Seek, SeekFrom};
        let bytes: Vec<u8> = (0..=255u8).cycle().take(4000).collect();
        let source = Source::complete(Arc::new(bytes.clone()));
        let mut reader = Reader::new(source, Arc::new(|| false));
        let mut buf = [0u8; 10];
        assert_eq!(reader.read(&mut buf).unwrap(), 10);
        assert_eq!(&buf, &bytes[..10]);
        reader.seek(SeekFrom::End(-4)).unwrap();
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, bytes[3996..]);
    }

    /// A 1.5 s AV1 + AAC file with its index first (`ftyp`, `moov`, `free`, `mdat`).
    const AV1_AAC: &[u8] = include_bytes!("../../tests/fixtures/av1_clip.mp4");

    fn ranged_head(total: usize) -> dc_http::download::Head {
        dc_http::download::Head {
            partial: true,
            start: 0,
            total: Some(total as u64),
            content_type: String::new(),
        }
    }

    /// Decodes the sound of `source` as it streams, on another thread; the result is the samples decoded by the time
    /// the first ones came out, or `None` when the decode ended without any.
    fn first_sound(source: &Arc<Source>) -> std::sync::mpsc::Receiver<Option<usize>> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let source = Arc::clone(source);
        std::thread::spawn(move || {
            let reader = Reader::new(Arc::clone(&source), Arc::new(|| false));
            let scanned = source.demux_len().map(|len| len as u64);
            let mut sender = Some(sender);
            let _ = dc_voice::sound::decode_stream(reader, scanned, |samples| {
                if let Some(sender) = sender.take() {
                    let _ = sender.send(Some(samples.len()));
                }
                true
            });
            if let Some(sender) = sender {
                let _ = sender.send(None);
            }
        });
        receiver
    }

    #[test]
    fn the_sound_of_a_faststart_file_starts_before_its_last_byte() {
        let source = Source::pending();
        assert!(source.front_head(&ranged_head(AV1_AAC.len()), usize::MAX));
        // Everything but the last byte: the demuxer must not reach for the media data's end to open the file.
        source.front_piece(&AV1_AAC[..AV1_AAC.len() - 1]);
        let sound = first_sound(&source);
        let first = sound.recv_timeout(Duration::from_secs(10));
        source.front_piece(&AV1_AAC[AV1_AAC.len() - 1..]);
        source.front_done(Ok(()));
        assert!(matches!(first, Ok(Some(count)) if count > 0), "{first:?}");
    }

    /// `AV1_AAC` laid out with its index last, after `pad` more bytes of media data: `ftyp`, `mdat`, `moov`, with the
    /// sample offsets moved to match.
    fn index_last(pad: usize) -> Vec<u8> {
        let boxes = top_boxes(AV1_AAC, 0, Some(AV1_AAC.len()));
        let part = |kind: &[u8; 4]| {
            let top = boxes.iter().find(|top| &top.kind == kind).unwrap();
            &AV1_AAC[top.offset..top.offset + top.len.unwrap()]
        };
        let (ftyp, mut moov, mdat) = (part(b"ftyp"), part(b"moov").to_vec(), part(b"mdat"));
        let old_payload = boxes.iter().find(|top| &top.kind == b"mdat").unwrap().offset + 8;
        let new_payload = ftyp.len() + 8 + pad;
        let mut at = 0;
        while let Some(found) = moov[at..].windows(4).position(|window| window == b"stco") {
            let table = at + found + 4;
            let count = u32::from_be_bytes(moov[table + 4..table + 8].try_into().unwrap()) as usize;
            for entry in 0..count {
                let slot = table + 8 + entry * 4;
                let offset = u32::from_be_bytes(moov[slot..slot + 4].try_into().unwrap()) as usize;
                let moved = (offset - old_payload + new_payload) as u32;
                moov[slot..slot + 4].copy_from_slice(&moved.to_be_bytes());
            }
            at = table + 8 + count * 4;
        }
        let mut out = ftyp.to_vec();
        out.extend_from_slice(&((mdat.len() + pad) as u32).to_be_bytes());
        out.extend_from_slice(b"mdat");
        out.resize(new_payload, 0);
        out.extend_from_slice(&mdat[8..]);
        out.extend_from_slice(&moov);
        out
    }

    #[test]
    fn the_sound_of_a_file_indexed_last_starts_from_the_end_piece() {
        // Far more media data than the demuxer's read-ahead, so it seeks over most of it and reads its end.
        let bytes = index_last(4 * dc_voice::sound::STREAM_READ_AHEAD);
        let source = Source::pending();
        assert!(source.front_head(&ranged_head(bytes.len()), usize::MAX));
        let (more, tail) = source.front_piece(&bytes[..64]);
        assert!(more);
        let (start, to) = tail.expect("the index is asked for apart");
        let media_end = top_boxes(&bytes, 0, Some(bytes.len()))
            .iter()
            .find(|atom| &atom.kind == b"moov")
            .unwrap()
            .offset;
        assert_eq!(media_end - start, dc_voice::sound::STREAM_READ_AHEAD);
        let mut tail_head = ranged_head(bytes.len());
        tail_head.start = start as u64;
        assert!(source.tail_head(&tail_head, start));
        assert!(source.tail_piece(&bytes[start..=to]));
        // Only the file's first 64 bytes and its end piece are in.
        assert!(matches!(source.index(&|| false), Ok(Index::Moov { .. })));
        let sound = first_sound(&source);
        let first = sound.recv_timeout(Duration::from_secs(10));
        source.front_piece(&bytes[64..]);
        source.front_done(Ok(()));
        assert!(matches!(first, Ok(Some(count)) if count > 0), "{first:?}");
    }

    #[test]
    fn a_failed_or_short_download_wakes_the_readers_with_its_reason() {
        let source = Source::pending();
        let head = dc_http::download::Head {
            partial: true,
            start: 0,
            total: Some(100),
            content_type: String::new(),
        };
        source.front_head(&head, usize::MAX);
        source.front_piece(&[0; 10]);
        source.front_done(Ok(()));
        assert_eq!(
            source.read(50, 10, &|| false, |_| ()),
            Err(ReadError::Failed("video download ended early".to_owned()))
        );
    }

    #[test]
    fn a_wake_between_the_cancel_check_and_the_wait_is_not_lost() {
        let source = Source::pending();
        // A seek lands just after the reader found nothing to cancel: its flag and its wake both come before the
        // reader waits.
        let sought = AtomicBool::new(false);
        let cancel = || {
            let before = sought.swap(true, Ordering::SeqCst);
            if !before {
                source.wake();
            }
            before
        };
        let began = std::time::Instant::now();
        assert_eq!(source.read(0, 10, &cancel, |_| ()), Err(ReadError::Cancelled));
        assert!(
            began.elapsed() < WAIT_SLICE / 2,
            "the reader slept through the wake: {:?}",
            began.elapsed()
        );
    }

    #[test]
    fn a_read_asks_for_its_first_missing_byte() {
        let bytes: Vec<u8> = (0..=255u8).cycle().take(2_000_000).collect();
        let source = Source::pending();
        assert!(source.front_head(&ranged_head(bytes.len()), bytes.len()));
        source.front_piece(&bytes[..100_000]);
        source.prioritize(1_000_000);
        assert_eq!(source.next_range(), Some((1_000_000, 1_999_999)));
        assert!(source.range_piece(1_000_000, &bytes[1_000_000..1_100_000]));
        source.prioritize(500_000);
        assert_eq!(source.next_range(), Some((500_000, 999_999)));
        assert!(source.range_piece(500_000, &bytes[500_000..600_000]));
        // A sample across the end of what the first seek fetched: the download goes on from its first missing
        // byte, not from its start (which is in) or the earliest gap.
        source.prioritize_missing(1_099_000, 2_000);
        assert_eq!(source.next_range(), Some((1_100_000, 1_999_999)));
        // One whose bytes are in asks for nothing.
        source.prioritize_missing(10_000, 2_000);
        assert_eq!(source.state.lock().unwrap().seek_target, None);
    }

    #[test]
    fn sparse_range_writes_fill_gaps_in_place_without_exceeding_file_size() {
        let bytes: Vec<u8> = (0..=255u8).cycle().take(1_000_000).collect();
        let source = Source::pending();
        assert!(source.front_head(&ranged_head(bytes.len()), bytes.len()));
        source.front_piece(&bytes[..100_000]);
        assert!(!source.is_sparse());
        assert_eq!(source.downloaded_ranges(), vec![(0, 100_000)]);

        // Seeking forward past the threshold marks a seek target and computes the ranged gap.
        source.prioritize(700_000);
        assert_eq!(source.next_range(), Some((700_000, 999_999)));
        assert!(source.range_piece(700_000, &bytes[700_000..]));
        assert!(source.is_sparse());
        assert_eq!(
            source.downloaded_ranges(),
            vec![(0, 100_000), (700_000, 1_000_000)]
        );
        // Memory stays bounded by the file size: written directly into `front`.
        assert_eq!(source.state.lock().unwrap().front.len(), bytes.len());
        assert!(source.state.lock().unwrap().front.capacity() <= bytes.len());
        assert_eq!(
            source.read(750_000, 32, &|| false, <[u8]>::to_vec),
            Ok(bytes[750_000..750_032].to_vec())
        );

        // Next gap fills only the missing middle without re-fetching 700_000..1_000_000.
        assert_eq!(source.next_range(), Some((100_000, 699_999)));
        assert!(source.range_piece(100_000, &bytes[100_000..700_000]));
        assert_eq!(source.next_range(), None);
        source.front_done(Ok(()));
        assert_eq!(source.whole().as_deref(), Some(&bytes));
    }
}
