//! Silent GIFV playback: modules 265705/619517, with bounded native frame storage.
use super::{
    Root,
    nameplate_animation::{self, Playback, StoredFrame},
};
use crate::net::Request;
use dc_state::{Embed, Id};
use gpui::{
    AnyElement, Context, Corners, EntityId, IntoElement, RenderImage, SharedString, Window, canvas,
    div, prelude::*, px,
};
use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    sync::{
        Arc, Weak,
        mpsc::{Receiver, TryRecvError, sync_channel},
    },
    time::Instant,
};

pub(super) const PREFIX: &str = "gifv:";
const TOTAL_DECODED: usize = 48 * 1024 * 1024;
/// Clips decoded while they play may use this much on top: they start when whole ones have filled the rest.
const EXTRA_STREAMED: usize = 16 * 1024 * 1024;
const TOTAL_ENCODED: usize = 16 * 1024 * 1024;
const DECODE_RESERVE: usize = crate::video_clip::MAX_DECODED;
/// A download that fails is tried once more the next time its embed comes into view.
const FETCH_ATTEMPTS: u8 = 2;
type PaintedFrame = (Arc<RenderImage>, Option<Arc<RenderImage>>);
type Clip = nameplate_animation::Clip<StoredFrame>;
type Whole = crate::video_clip::Clip<StoredFrame>;
/// Pictures a streamed clip decodes ahead of the one shown.
const AHEAD: usize = 3;

/// Those ahead, the one waiting to be queued and the one shown.
fn streamed_bytes(picture: usize) -> usize {
    picture.saturating_mul(AHEAD + 2)
}

/// What a decode job hands back.
enum Decoded {
    Whole(Whole),
    /// The clip's pictures do not all fit in memory: how long each is shown, and the bytes of one.
    Streamed(Vec<std::time::Duration>, usize),
}

impl Decoded {
    fn bytes(&self) -> usize {
        match self {
            Self::Whole(clip) => clip.bytes,
            Self::Streamed(_, picture) => streamed_bytes(*picture),
        }
    }

    /// The most all clips may hold with this one.
    fn most(&self) -> usize {
        match self {
            Self::Whole(_) => TOTAL_DECODED,
            Self::Streamed(..) => TOTAL_DECODED + EXTRA_STREAMED,
        }
    }
}

/// A clip that is ready to play.
enum Loaded {
    Whole(Arc<Clip>),
    Streamed(Stream),
}

impl Loaded {
    fn duration(&self) -> std::time::Duration {
        match self {
            Self::Whole(clip) => clip.duration,
            Self::Streamed(stream) => stream.timing.duration,
        }
    }

    fn next_delay(&self, elapsed: std::time::Duration) -> std::time::Duration {
        match self {
            Self::Whole(clip) => clip.next_delay(elapsed),
            Self::Streamed(stream) if stream.behind => BEHIND,
            Self::Streamed(stream) => stream.timing.next_delay(elapsed),
        }
    }

    fn resident_bytes(&self) -> usize {
        match self {
            Self::Whole(clip) => clip.frames.iter().map(|frame| frame.resident_bytes()).sum(),
            Self::Streamed(stream) => stream.ahead,
        }
    }
}

/// When to look again for a picture its decoder has not finished yet.
const BEHIND: std::time::Duration = std::time::Duration::from_millis(15);

/// A clip decoded while it plays: a decoder thread keeps at most [`AHEAD`] pictures ready, waits
/// while they are unshown and ends when this is dropped.
struct Stream {
    timing: Arc<nameplate_animation::Clip<()>>,
    pictures: Receiver<(usize, image::RgbaImage)>,
    shown: Option<usize>,
    behind: bool,
    ahead: usize,
    _ticket: Arc<()>,
}

impl Stream {
    fn start(
        bytes: Arc<Vec<u8>>,
        size: (u32, u32),
        timing: Vec<std::time::Duration>,
        picture: usize,
        elapsed: std::time::Duration,
    ) -> Option<Self> {
        let timing = nameplate_animation::Clip::<()>::from_frames(
            timing.into_iter().map(|duration| (duration, ())),
        )?;
        let first = timing.frame_at(elapsed);
        let ticket = Arc::new(());
        let live = Arc::downgrade(&ticket);
        let (sender, pictures) = sync_channel(AHEAD);
        // The decoder waits for its pictures to be shown, which would hold a worker of the pool.
        std::thread::Builder::new()
            .name("gifv-stream".into())
            .spawn(move || {
                if let Err(error) = crate::video_clip::stream(&bytes, size, first, &live, &sender)
                    && live.strong_count() != 0
                {
                    tracing::debug!("silent clip stopped: {error}");
                }
            })
            .ok()?;
        Some(Self {
            timing,
            pictures,
            shown: None,
            behind: true,
            ahead: picture * (AHEAD + 1),
            _ticket: ticket,
        })
    }

    /// Takes pictures until the one for `elapsed` is reached and returns the last one taken. A late
    /// decoder shows what it has; `Err` once it has stopped.
    fn advance(
        &mut self,
        elapsed: std::time::Duration,
    ) -> Result<Option<(usize, image::RgbaImage)>, ()> {
        let wanted = self.timing.frame_at(elapsed);
        let mut latest = None;
        while self.shown != Some(wanted) {
            match self.pictures.try_recv() {
                Ok(picture) => {
                    self.shown = Some(picture.0);
                    latest = Some(picture);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) if latest.is_none() => return Err(()),
                Err(TryRecvError::Disconnected) => break,
            }
        }
        self.behind = self.shown != Some(wanted);
        Ok(latest)
    }
}

struct DecodeJob {
    key: String,
    bytes: Arc<Vec<u8>>,
    size: (u32, u32),
    ticket: Weak<()>,
    /// Decoded while it plays, however short it is.
    streamed: bool,
}

fn decode_inline(
    bytes: &[u8],
    size: (u32, u32),
    ticket: &Weak<()>,
    streamed: bool,
) -> Result<Decoded, String> {
    if let Some((timing, picture)) = crate::video_clip::streamed(bytes, size, streamed)? {
        return Ok(Decoded::Streamed(timing, picture));
    }
    let mut compressor = zstd::bulk::Compressor::new(1).ok();
    crate::video_clip::decode_while(
        bytes,
        size,
        || ticket.strong_count() != 0,
        |frame| {
            // Keep large pictures directly readable.
            if frame.as_raw().len() <= 512 * 1024 {
                StoredFrame::pack(frame, &mut compressor)
            } else {
                StoredFrame::Plain(frame)
            }
        },
    )
    .map(Decoded::Whole)
}

struct Entry {
    url: String,
    size: (u32, u32),
    epoch: u64,
    fetched: bool,
    encoded: Option<Arc<Vec<u8>>>,
    decoding: Option<Arc<()>>,
    failed: bool,
    /// Decoding it whole failed: it is decoded while it plays instead, on the processor.
    whole_failed: bool,
    /// Downloads that failed, and whether the next view may try again.
    fetch_failures: u8,
    retry_on_view: bool,
    /// The encoded bytes did not fit under `TOTAL_ENCODED`: the download repeats when room appears.
    waiting: bool,
    /// Always autoplay regardless of the chat `animate_gifs` setting (used by the media lightbox).
    always_play: bool,
    clip: Option<Loaded>,
    bytes: usize,
    clock: Playback,
    frame: Option<(usize, Arc<RenderImage>)>,
    /// The region view that last registered this clip (used to keep reused regions' clips alive).
    view: Option<EntityId>,
}

pub(super) struct Cache {
    entries: HashMap<String, Entry>,
    /// Encoded bytes preserved across scroll-off while within [`TOTAL_ENCODED`], keyed by clip key.
    encoded_cache: HashMap<String, (Arc<Vec<u8>>, Instant)>,
    seen: HashMap<String, bool>,
    visible: HashMap<String, bool>,
    epoch: u64,
    start: Instant,
    hovered: Option<String>,
    deadline: Option<Instant>,
    generation: u64,
    /// Includes jobs cancelled by scrolling away until their workers return.
    in_flight: usize,
    last_visible: Option<Instant>,
    retired: u64,
    /// Encoded or decoded memory was released since the last `prepare`.
    room: bool,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            encoded_cache: HashMap::new(),
            seen: HashMap::new(),
            visible: HashMap::new(),
            epoch: 0,
            start: Instant::now(),
            hovered: None,
            deadline: None,
            generation: 0,
            in_flight: 0,
            last_visible: None,
            retired: 0,
            room: false,
        }
    }
}

#[derive(Default)]
struct Preparation {
    fetch: Vec<(String, String)>,
    decode: Vec<DecodeJob>,
    retired: Vec<Arc<RenderImage>>,
    deadline: Option<Instant>,
}

fn should_play(visible: bool, focused: bool, autoplay: bool, hovered: bool) -> bool {
    visible && focused && (autoplay || hovered)
}

pub(super) fn supported_dimensions(width: u32, height: u32) -> bool {
    (width <= 6016 && height <= 3384) || (width <= 3384 && height <= 6016)
}

impl Cache {
    /// Capture only: each clip's state for the harness's `gifv state` line (hosts only, no full addresses).
    #[cfg(feature = "capture")]
    pub(super) fn report(&self) -> String {
        let mut rows: Vec<String> = self
            .entries
            .values()
            .map(|entry| {
                let host = entry
                    .url
                    .split('/')
                    .nth(2)
                    .unwrap_or_default()
                    .to_owned();
                format!(
                    "{host} fetched={} failed={} fetch_failures={} decoding={} frames={} playing={} streamed={} drawn={:?}",
                    entry.encoded.is_some(),
                    entry.failed,
                    entry.fetch_failures,
                    entry.decoding.is_some(),
                    entry.clip.as_ref().map_or(0, |clip| match clip {
                        Loaded::Whole(clip) => clip.frames.len(),
                        Loaded::Streamed(stream) => stream.timing.frames.len(),
                    }),
                    entry.clock.playing,
                    matches!(entry.clip, Some(Loaded::Streamed(_))),
                    entry.frame.as_ref().map(|(_, image)| {
                        let size = image.size(0);
                        (size.width.0, size.height.0)
                    }),
                )
            })
            .collect();
        rows.sort();
        rows.join("; ")
    }

    fn encoded_used(&self) -> usize {
        self.entries
            .values()
            .filter_map(|entry| entry.encoded.as_ref())
            .chain(self.encoded_cache.values().map(|(bytes, _)| bytes))
            .map(|bytes| bytes.len())
            .sum()
    }

    fn decoded_used(&self) -> usize {
        self.entries.values().map(|entry| entry.bytes).sum()
    }

    fn playing(&self, key: &str) -> bool {
        self.visible.get(key) == Some(&true) || self.seen.get(key) == Some(&true)
    }

    /// Drops the downloads of clips that are not on screen until `needed` more bytes fit.
    fn evict_encoded(&mut self, keep: &str, needed: usize) {
        let mut used = self.encoded_used();
        if used.saturating_add(needed) > TOTAL_ENCODED && !self.encoded_cache.is_empty() {
            let mut cached: Vec<(Instant, String)> = self
                .encoded_cache
                .iter()
                .filter(|(key, _)| key.as_str() != keep)
                .map(|(key, (_, at))| (*at, key.clone()))
                .collect();
            cached.sort_by_key(|(at, _)| *at);
            for (_, key) in cached {
                if used.saturating_add(needed) <= TOTAL_ENCODED {
                    break;
                }
                if let Some((bytes, _)) = self.encoded_cache.remove(&key) {
                    used -= bytes.len();
                    self.room = true;
                }
            }
        }
        let keys: Vec<String> = self
            .entries
            .iter()
            .filter(|(key, entry)| {
                key.as_str() != keep
                    && entry.encoded.is_some()
                    && entry.decoding.is_none()
                    && !matches!(entry.clip, Some(Loaded::Streamed(_)))
                    && !self.playing(key)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            if used.saturating_add(needed) <= TOTAL_ENCODED {
                break;
            }
            if let Some(entry) = self.entries.get_mut(&key)
                && let Some(bytes) = entry.encoded.take()
            {
                used -= bytes.len();
                entry.fetched = false;
                self.room = true;
            }
        }
    }

    /// Drops decoded clips that are not on screen until `needed` more bytes fit; their frames are returned for
    /// the caller to release.
    fn evict_clips(&mut self, keep: &str, needed: usize, most: usize) -> Vec<Arc<RenderImage>> {
        let mut retired = Vec::new();
        let mut used = self.decoded_used();
        let keys: Vec<String> = self
            .entries
            .iter()
            .filter(|(key, entry)| {
                key.as_str() != keep && entry.clip.is_some() && !self.playing(key)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in keys {
            if used.saturating_add(needed) <= most {
                break;
            }
            if let Some(entry) = self.entries.get_mut(&key) {
                used -= entry.bytes;
                entry.clip = None;
                entry.bytes = 0;
                if let Some((_, image)) = entry.frame.take() {
                    retired.push(image);
                }
                self.room = true;
            }
        }
        self.retired += retired.len() as u64;
        retired
    }

    fn fetched(&mut self, key: &str, bytes: Vec<u8>) {
        if !self.entries.contains_key(key) {
            return;
        }
        if bytes.len() > crate::video_clip::MAX_ENCODED {
            // Too big to ever play: the poster stays.
            if let Some(entry) = self.entries.get_mut(key) {
                entry.failed = true;
            }
            return;
        }
        self.evict_encoded(key, bytes.len());
        let fits = self.encoded_used().saturating_add(bytes.len()) <= TOTAL_ENCODED;
        if let Some(entry) = self.entries.get_mut(key) {
            if fits {
                entry.encoded = Some(Arc::new(bytes));
                entry.waiting = false;
            } else {
                // Busy channel: this clip waits for room and downloads again then.
                entry.fetched = false;
                entry.waiting = true;
            }
        }
    }

    /// A download that did not arrive: the poster stays, and the next view of the embed asks once more.
    fn fetch_failed(&mut self, key: &str) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.fetch_failures += 1;
            if entry.fetch_failures >= FETCH_ATTEMPTS {
                entry.failed = true;
            } else {
                entry.retry_on_view = true;
            }
        }
    }

    fn register(&mut self, key: &str, url: &str, size: (u32, u32)) {
        self.register_with_play(key, url, size, false);
    }

    fn register_with_play(&mut self, key: &str, url: &str, size: (u32, u32), always_play: bool) {
        let reused = (!self.entries.contains_key(key))
            .then(|| {
                self.encoded_cache
                    .remove(key)
                    .map(|(bytes, _)| bytes)
                    .or_else(|| {
                        self.entries
                            .values()
                            .find(|entry| entry.url == url)
                            .and_then(|entry| entry.encoded.clone())
                    })
            })
            .flatten();
        let view = super::motion::current_view();
        let entry = self.entries.entry(key.to_owned()).or_insert_with(|| Entry {
            url: url.to_owned(),
            size,
            epoch: self.epoch,
            fetched: reused.is_some(),
            encoded: reused,
            decoding: None,
            failed: false,
            whole_failed: false,
            fetch_failures: 0,
            retry_on_view: false,
            waiting: false,
            always_play,
            clip: None,
            bytes: 0,
            clock: Playback::default(),
            frame: None,
            view,
        });
        entry.epoch = self.epoch;
        entry.always_play = always_play;
        entry.view = view;
        if entry.size != size {
            entry.decoding = None;
            // Keep the last picture while the new size loads, then replace it
            // even if playback is still at the same index.
            if let Some((index, _)) = &mut entry.frame {
                *index = usize::MAX;
            }
            entry.size = size;
            entry.clip = None;
            entry.bytes = 0;
        }
    }

    #[cfg(test)]
    fn prepare(&mut self, focused: bool, autoplay: bool) -> Preparation {
        self.prepare_with_reused(focused, autoplay, &HashSet::new())
    }

    fn prepare_with_reused(
        &mut self,
        focused: bool,
        autoplay: bool,
        reused: &HashSet<EntityId>,
    ) -> Preparation {
        if !reused.is_empty() {
            for (key, entry) in &mut self.entries {
                if entry.view.is_some_and(|view| reused.contains(&view)) {
                    entry.epoch = self.epoch;
                    if let Some(&was_visible) = self.visible.get(key) {
                        self.seen.entry(key.clone()).or_insert(was_visible);
                    }
                }
            }
        }
        self.epoch += 1;
        let mut out = Preparation::default();
        self.visible = std::mem::take(&mut self.seen);
        if focused && !self.visible.is_empty() {
            self.last_visible = Some(Instant::now());
        }
        let mut stashed = Vec::new();
        let mut kept = HashMap::with_capacity(self.entries.len());
        for (key, mut entry) in self.entries.drain() {
            if entry.epoch + 1 >= self.epoch {
                kept.insert(key, entry);
            } else {
                if let Some((_, image)) = entry.frame.take() {
                    out.retired.push(image);
                }
                if let Some(bytes) = entry.encoded.take() {
                    stashed.push((key, bytes));
                }
            }
        }
        self.entries = kept;
        let now = Instant::now();
        for (key, bytes) in stashed {
            if bytes.len() <= TOTAL_ENCODED {
                self.evict_encoded(&key, bytes.len());
                if self.encoded_used().saturating_add(bytes.len()) <= TOTAL_ENCODED {
                    self.encoded_cache.insert(key, (bytes, now));
                }
            }
        }
        if std::mem::take(&mut self.room) {
            for entry in self.entries.values_mut() {
                entry.waiting = false;
            }
        }
        let mut reserved = self
            .entries
            .values()
            .map(|entry| entry.bytes)
            .sum::<usize>()
            + self.in_flight * DECODE_RESERVE;
        let mut held = self.decoded_used();
        let now = self.start.elapsed();
        for (key, entry) in &mut self.entries {
            let visible = self.visible.get(key);
            let play = should_play(
                visible == Some(&true),
                focused,
                autoplay || entry.always_play,
                self.hovered.as_ref() == Some(key),
            );
            if !play {
                entry.decoding = None;
            }
            if let Some(clip) = &entry.clip {
                entry.clock.tick(now, play, true, clip.duration());
                if entry.clock.playing {
                    let deadline = Instant::now() + clip.next_delay(entry.clock.elapsed);
                    out.deadline = Some(out.deadline.map_or(deadline, |old| old.min(deadline)));
                }
            }
            if visible.is_none() {
                if std::mem::take(&mut entry.retry_on_view) {
                    entry.fetched = false;
                }
                if entry.bytes > 0 {
                    reserved -= entry.bytes;
                    held -= entry.bytes;
                    self.room = true;
                }
                entry.clip = None;
                entry.bytes = 0;
                if let Some((_, image)) = entry.frame.take() {
                    out.retired.push(image);
                }
            }
        }
        // Started only once every clip that left the screen has given its room back: the map's order must not
        // decide whether a waiting clip starts on this frame or the next.
        for (key, entry) in &mut self.entries {
            let play = should_play(
                self.visible.get(key) == Some(&true),
                focused,
                autoplay || entry.always_play,
                self.hovered.as_ref() == Some(key),
            );
            if play && !entry.failed {
                if !entry.fetched && !entry.waiting {
                    entry.fetched = true;
                    out.fetch.push((key.clone(), entry.url.clone()));
                }
                if entry.clip.is_none()
                    && entry.decoding.is_none()
                    && !entry.waiting
                    && self.in_flight < 2
                    && let Some(encoded) = &entry.encoded
                {
                    // Several clips in a row fill the memory for whole ones. The next one is decoded while it plays
                    // then, or it would stand still until another leaves the screen.
                    let streamed =
                        entry.whole_failed || reserved + DECODE_RESERVE > TOTAL_DECODED;
                    let needed =
                        streamed_bytes(entry.size.0 as usize * entry.size.1 as usize * 4);
                    if streamed && held + needed > TOTAL_DECODED + EXTRA_STREAMED {
                        continue;
                    }
                    let ticket = Arc::new(());
                    out.decode.push(DecodeJob {
                        key: key.clone(),
                        bytes: encoded.clone(),
                        size: entry.size,
                        ticket: Arc::downgrade(&ticket),
                        streamed,
                    });
                    entry.decoding = Some(ticket);
                    self.in_flight += 1;
                    if streamed {
                        reserved += needed;
                        held += needed;
                    } else {
                        reserved += DECODE_RESERVE;
                        held += DECODE_RESERVE;
                    }
                }
            }
        }
        self.retired += out.retired.len() as u64;
        out
    }

    pub(super) fn suspend_if_idle(&mut self, now: Instant) {
        if self.last_visible.is_none_or(|at| {
            now.saturating_duration_since(at) >= super::memory_release::HIDDEN_DETACH_AFTER
        }) {
            self.suspend();
        }
    }

    /// A short switch keeps the loop hot. Once the window has stayed hidden,
    /// keep the last painted frame and the download for an immediate return.
    pub(super) fn suspend(&mut self) {
        self.encoded_cache.clear();
        self.room = true;
        self.deadline = None;
        self.generation += 1;
        for entry in self.entries.values_mut() {
            entry.decoding = None;
            entry.clock.suspend();
            entry.clip = None;
            entry.bytes = 0;
        }
    }

    /// A worker holds only a weak ticket. Leaving the channel, resizing or
    /// pausing revokes it, but the slot remains occupied until the decoder
    /// actually exits. A later visit to the same URL gets a different ticket.
    fn finish_decode(
        &mut self,
        key: &str,
        ticket: &Weak<()>,
        decoded: Result<Decoded, String>,
    ) -> (Vec<Arc<RenderImage>>, Option<EntityId>) {
        self.in_flight -= 1;
        if ticket.strong_count() == 0 {
            // The old view may be gone. Give any newly visible clips a turn.
            return (Vec::new(), None);
        }
        let retired = self.decoded(key, decoded);
        (retired, self.view_of(key).flatten())
    }

    /// A finished decode. Clips that are not on screen make room first; a clip that still does not fit waits for
    /// room (its download stays), and only one that could never fit fails. The frames to release come back.
    fn decoded(&mut self, key: &str, decoded: Result<Decoded, String>) -> Vec<Arc<RenderImage>> {
        let mut retired = Vec::new();
        let Some(entry) = self.entries.get_mut(key) else {
            return retired;
        };
        entry.decoding = None;
        match decoded {
            Ok(clip) if clip.bytes() <= TOTAL_DECODED => {
                let (bytes, most) = (clip.bytes(), clip.most());
                retired = self.evict_clips(key, bytes, most);
                let fits = self.decoded_used().saturating_add(bytes) <= most;
                if let Some(entry) = self.entries.get_mut(key) {
                    if fits {
                        entry.bytes = bytes;
                        entry.clip = match clip {
                            Decoded::Whole(clip) => {
                                Clip::from_frames(clip.frames).map(Loaded::Whole)
                            }
                            Decoded::Streamed(timing, picture) => {
                                entry.encoded.clone().and_then(|encoded| {
                                    let elapsed = entry.clock.elapsed;
                                    Stream::start(encoded, entry.size, timing, picture, elapsed)
                                        .map(Loaded::Streamed)
                                })
                            }
                        };
                        entry.failed = entry.clip.is_none();
                    } else {
                        // Decoded again once something is released.
                        entry.waiting = true;
                    }
                }
            }
            _ if entry.whole_failed => entry.failed = true,
            _ => entry.whole_failed = true,
        }
        retired
    }

    /// The views the playing clips were drawn in, each once; `None` when one of them was drawn where no view was
    /// known (the whole window is redrawn then).
    fn playing_views(&self) -> Option<Vec<EntityId>> {
        let mut views = Vec::new();
        for entry in self.entries.values() {
            if entry.clip.is_some() && entry.clock.playing {
                let view = entry.view?;
                if !views.contains(&view) {
                    views.push(view);
                }
            }
        }
        Some(views)
    }

    /// The view the clip `key` was last drawn in: `None` for a clip no longer kept, `Some(None)` when no view was
    /// known.
    fn view_of(&self, key: &str) -> Option<Option<EntityId>> {
        self.entries.get(key).map(|entry| entry.view)
    }

    fn frame(&mut self, key: &str) -> Option<PaintedFrame> {
        let entry = self.entries.get_mut(key)?;
        let Some(clip) = &mut entry.clip else {
            let (_, frame) = entry.frame.as_ref()?;
            return Some((frame.clone(), None));
        };
        if !entry.clock.started {
            return None;
        }
        let (index, buffer) = match clip {
            Loaded::Whole(clip) => {
                let index = clip.frame_at(entry.clock.elapsed);
                if let Some((known, image)) = &entry.frame
                    && *known == index
                {
                    return Some((image.clone(), None));
                }
                (index, clip.frames[index].pixels()?.into_owned())
            }
            Loaded::Streamed(stream) => match stream.advance(entry.clock.elapsed) {
                Ok(Some(picture)) => picture,
                stopped => {
                    if stopped.is_err() {
                        // The last picture stays, or the poster when there was none.
                        entry.failed = true;
                        entry.clip = None;
                        entry.bytes = 0;
                        self.room = true;
                    }
                    let (_, frame) = entry.frame.as_ref()?;
                    return Some((frame.clone(), None));
                }
            },
        };
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        let retired = entry
            .frame
            .replace((index, image.clone()))
            .map(|(_, image)| image);
        self.retired += u64::from(retired.is_some());
        Some((image, retired))
    }
}

fn key(message: Id, index: usize, url: &str) -> String {
    let mut hash = std::hash::DefaultHasher::new();
    url.hash(&mut hash);
    format!("{PREFIX}{message}:{index}:{:x}", hash.finish())
}

impl Root {
    /// Capture only: the silent clips' states (`gifv state`).
    #[cfg(feature = "capture")]
    pub(crate) fn gifv_report(&self) -> String {
        self.inline_videos.borrow().report()
    }

    pub(super) fn inline_video_fetched(&mut self, key: &str, bytes: Vec<u8>) {
        self.inline_videos.borrow_mut().fetched(key, bytes);
    }

    pub(super) fn inline_video_failed(&mut self, key: &str) {
        self.inline_videos.borrow_mut().fetch_failed(key);
    }

    pub(super) fn prepare_inline_videos(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let autoplay = self.pref_on("animate_gifs", true) && !crate::ui::motion::reduced();
        let reused = super::regions::reused();
        let focused = super::motion::effective_focus(
            window.is_window_active(),
            super::memory_release::window_effectively_visible(window),
            super::plugin_hooks::always_animate_enabled()
                && !super::voice_video::is_fake_unfocused(),
        );
        let work = self.inline_videos.borrow_mut().prepare_with_reused(
            focused,
            autoplay,
            &reused,
        );
        for image in work.retired {
            cx.drop_image(image, Some(window));
        }
        for (key, url) in work.fetch {
            let _ = self.requests.send(Request::Image { key, url });
        }
        for DecodeJob {
            key,
            bytes,
            size,
            ticket,
            streamed,
        } in work.decode
        {
            cx.spawn(async move |this, cx| {
                let (ticket, decoded) = cx
                    .background_executor()
                    .spawn(async move {
                        let decoded = decode_inline(&bytes, size, &ticket, streamed);
                        (ticket, decoded)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let (retired, view) = this
                        .inline_videos
                        .borrow_mut()
                        .finish_decode(&key, &ticket, decoded);
                    for image in retired {
                        cx.drop_image(image, None);
                    }
                    // A cancelled completion can make room for a different view.
                    match view {
                        Some(view) => super::regions::wake_views(cx, &[view]),
                        None => cx.notify(),
                    }
                });
            })
            .detach();
        }
        let scheduled = {
            let mut cache = self.inline_videos.borrow_mut();
            match work.deadline {
                Some(deadline) if cache.deadline.is_none_or(|old| deadline < old) => {
                    cache.deadline = Some(deadline);
                    cache.generation += 1;
                    Some((cache.generation, deadline))
                }
                None if cache.deadline.is_some() => {
                    cache.deadline = None;
                    cache.generation += 1;
                    None
                }
                _ => None,
            }
        };
        if let Some((generation, deadline)) = scheduled {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(deadline.saturating_duration_since(Instant::now()))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let mut cache = this.inline_videos.borrow_mut();
                    if cache.generation == generation {
                        cache.deadline = None;
                        // The next frame of each playing clip: the views they are drawn in, not the whole window
                        // (a notify of the main view redraws every region, the message list with it).
                        let views = cache.playing_views();
                        drop(cache);
                        match views {
                            Some(views) if !views.is_empty() => {
                                super::regions::wake_views(cx, &views)
                            }
                            Some(_) => {}
                            None => cx.notify(),
                        }
                    }
                });
            })
            .detach();
        }
    }

    pub(super) fn inline_video(
        &self,
        message: Id,
        index: usize,
        embed: &Embed,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if embed.kind != "gifv" {
            return None;
        }
        let video = embed.video.as_ref()?;
        if !supported_dimensions(video.width, video.height) {
            return None;
        }
        let url = video.src();
        // The clip is drawn at its poster's size (`eh` in module 265705 passes the thumbnail's).
        let (width, height) = super::embed_layout::gifv_size(embed)?;
        let key = key(message, index, url);
        let scale = f64::from(self.ui_scale.get().max(1.));
        self.inline_videos.borrow_mut().register(
            &key,
            url,
            (
                (width * scale).round() as u32,
                (height * scale).round() as u32,
            ),
        );
        let cache = self.inline_videos.clone();
        let hovered = key.clone();
        let root = cx.entity().downgrade();
        Some(
            div()
                .id(SharedString::from(format!("hover-{key}")))
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                    let mut cache = this.inline_videos.borrow_mut();
                    if *inside {
                        cache.hovered = Some(hovered.clone());
                    } else if cache.hovered.as_ref() == Some(&hovered) {
                        cache.hovered = None;
                    }
                    cx.notify();
                }))
                .child(
                    canvas(
                        |bounds, _, _| bounds,
                        move |bounds, _, window, cx| {
                            let area = f32::from(bounds.size.width) * f32::from(bounds.size.height);
                            if area <= 0. {
                                return;
                            }
                            let visible = bounds.intersect(&window.content_mask().bounds);
                            let visible_area = f32::from(visible.size.width).max(0.)
                                * f32::from(visible.size.height).max(0.);
                            if visible_area <= 0. {
                                return;
                            }
                            // LazyImage's observer uses a 60% intersection threshold (619517).
                            let playable = visible_area / area >= 0.6;
                            let notify = {
                                let mut cache = cache.borrow_mut();
                                cache.seen.insert(key.clone(), playable);
                                let epoch = cache.epoch;
                                if let Some(entry) = cache.entries.get_mut(&key) {
                                    entry.epoch = epoch;
                                }
                                cache.visible.get(&key) != Some(&playable)
                            };
                            if notify {
                                let root = root.clone();
                                cx.defer(move |cx| {
                                    let _ = root.update(cx, |_, cx| cx.notify());
                                });
                            }
                            if let Some((image, retired)) = cache.borrow_mut().frame(&key) {
                                if let Some(retired) = retired {
                                    cx.drop_image(retired, Some(window));
                                }
                                let _ = window.paint_image(
                                    bounds,
                                    bounds,
                                    Corners::all(px(4.)),
                                    image,
                                    0,
                                    false,
                                );
                            }
                        },
                    )
                    .size_full(),
                )
                .into_any_element(),
        )
    }

    /// The Quest Home hero's looping video (module 886328 `s4`), decoded at the box it fills: it plays while most
    /// of it is in view in the focused window, as a GIFV does, and shows nothing (the still under it) otherwise.
    pub(super) fn quests_hero_video(&self, url: &str, size: (f32, f32)) -> AnyElement {
        let mut hash = std::hash::DefaultHasher::new();
        url.hash(&mut hash);
        let key = format!("{PREFIX}quests-hero:{:x}", hash.finish());
        let scale = self.ui_scale.get().max(1.);
        self.inline_videos.borrow_mut().register(
            &key,
            url,
            (
                (size.0 * scale).round() as u32,
                (size.1 * scale).round() as u32,
            ),
        );
        let cache = self.inline_videos.clone();
        canvas(
            |bounds, _, _| bounds,
            move |bounds, _, window, cx| {
                let area = f32::from(bounds.size.width) * f32::from(bounds.size.height);
                let visible = bounds.intersect(&window.content_mask().bounds);
                let visible_area =
                    f32::from(visible.size.width).max(0.) * f32::from(visible.size.height).max(0.);
                if area <= 0. || visible_area <= 0. {
                    return;
                }
                {
                    let mut cache = cache.borrow_mut();
                    cache.seen.insert(key.clone(), visible_area / area >= 0.6);
                    let epoch = cache.epoch;
                    if let Some(entry) = cache.entries.get_mut(&key) {
                        entry.epoch = epoch;
                    }
                }
                if let Some((image, retired)) = cache.borrow_mut().frame(&key) {
                    if let Some(retired) = retired {
                        cx.drop_image(retired, Some(window));
                    }
                    let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
                }
            },
        )
        .size_full()
        .into_any_element()
    }

    /// Silent looping GIFV layer for the media lightbox: always plays while open in the focused window
    /// and reuses already-downloaded chat GIFV bytes when available.
    pub(super) fn lightbox_inline_video(
        &self,
        item_key: &str,
        url: &str,
        size: (u32, u32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut hash = std::hash::DefaultHasher::new();
        url.hash(&mut hash);
        let key = format!("{PREFIX}lb:{item_key}:{:x}", hash.finish());
        self.always_playing_video(key, url, size, 0., cx)
    }

    /// Silent looping layer for a GIF picker tile whose picture is an MP4 (a GIFV favourite): drawn over the tile's
    /// first-frame poster once decoded, with the tile's 5px corners. Picker tiles always play, like its GIF tiles.
    pub(super) fn picker_inline_video(
        &self,
        gif_id: &str,
        url: &str,
        size: (u32, u32),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut hash = std::hash::DefaultHasher::new();
        gif_id.hash(&mut hash);
        url.hash(&mut hash);
        let key = format!("{PREFIX}pk:{:x}", hash.finish());
        self.always_playing_video(key, url, size, 5., cx)
    }

    fn always_playing_video(
        &self,
        key: String,
        url: &str,
        size: (u32, u32),
        radius: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.inline_videos.borrow_mut().register_with_play(
            &key,
            url,
            (size.0.max(1), size.1.max(1)),
            true,
        );
        let cache = self.inline_videos.clone();
        let root = cx.entity().downgrade();
        div()
            .absolute()
            .inset_0()
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, cx| {
                        let visible = bounds.intersect(&window.content_mask().bounds);
                        if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
                            return;
                        }
                        let notify = {
                            let mut cache = cache.borrow_mut();
                            cache.seen.insert(key.clone(), true);
                            let epoch = cache.epoch;
                            if let Some(entry) = cache.entries.get_mut(&key) {
                                entry.epoch = epoch;
                            }
                            cache.visible.get(&key) != Some(&true)
                        };
                        if notify {
                            let root = root.clone();
                            cx.defer(move |cx| {
                                let _ = root.update(cx, |_, cx| cx.notify());
                            });
                        }
                        if let Some((image, retired)) = cache.borrow_mut().frame(&key) {
                            if let Some(retired) = retired {
                                cx.drop_image(retired, Some(window));
                            }
                            let _ = window.paint_image(
                                bounds,
                                bounds,
                                Corners::all(px(radius)),
                                image,
                                0,
                                false,
                            );
                        }
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }

    pub(super) fn release_inline_videos(&mut self, cx: &mut gpui::App) {
        let images: Vec<_> = self
            .inline_videos
            .borrow_mut()
            .entries
            .drain()
            .filter_map(|(_, entry)| entry.frame.map(|(_, image)| image))
            .collect();
        cx.defer(move |cx| {
            for image in images {
                cx.drop_image(image, None);
            }
        });
    }

    #[cfg(feature = "capture")]
    pub(super) fn inline_video_status(&self) -> String {
        let cache = self.inline_videos.borrow();
        let mut frames: Vec<_> = cache
            .entries
            .values()
            .filter_map(|entry| entry.frame.as_ref().map(|(index, _)| *index))
            .collect();
        frames.sort_unstable();
        format!(
            "decoded={} bytes={} playing={} frames={frames:?} retired_textures={}",
            cache
                .entries
                .values()
                .filter(|entry| entry.clip.is_some())
                .count(),
            cache
                .entries
                .values()
                .map(|entry| entry.bytes)
                .sum::<usize>(),
            cache
                .entries
                .values()
                .filter(|entry| entry.clock.playing)
                .count(),
            cache.retired
        )
    }
}

/// The downloads and decoded clips this cache holds, for the memory report and the perf harness.
impl Cache {
    pub(super) fn perf_size(&self) -> crate::mem_size::Size {
        let mut size = crate::mem_size::Size::default();
        size.add(
            self.entries.len(),
            self.encoded_used()
                + self
                    .entries
                    .values()
                    .map(|entry| {
                        let frames = entry.clip.as_ref().map_or(0, Loaded::resident_bytes);
                        let painted = entry
                            .frame
                            .as_ref()
                            .map_or(0, |(_, image)| image.as_bytes(0).map_or(0, <[u8]>::len));
                        frames + painted
                    })
                    .sum::<usize>(),
        );
        size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn clip() -> Whole {
        Whole {
            frames: vec![(Duration::from_secs(1), image::RgbaImage::new(2, 2).into())],
            bytes: 16,
        }
    }

    #[test]
    fn a_chat_sized_gifv_enters_the_playback_cache() {
        let mut colors = [[220, 40, 55]; 30];
        colors[15..].fill([40, 200, 70]);
        let size = (360, 300);
        let encoded = crate::video_vod::synthetic_mp4(size.0, size.1, 30, &colors, 30).unwrap();
        let decoded = crate::video_clip::decode(&encoded, size).unwrap();
        assert_eq!(decoded.frames.len(), colors.len());
        assert_ne!(decoded.frames[0].1, decoded.frames[15].1);

        let token = Arc::new(());
        let Ok(Decoded::Whole(packed)) = decode_inline(&encoded, size, &Arc::downgrade(&token), false)
        else {
            panic!("a short clip is kept whole");
        };
        assert_eq!(packed.frames.len(), decoded.frames.len());
        assert_eq!(packed.bytes, decoded.bytes);
        assert!(
            packed
                .frames
                .iter()
                .map(|(_, f)| f.resident_bytes())
                .sum::<usize>()
                < packed.bytes / 2
        );
        for ((duration, original), (delay, frame)) in decoded.frames.into_iter().zip(&packed.frames)
        {
            assert_eq!(duration, *delay);
            assert_eq!(frame.pixels().unwrap().as_ref(), &original);
        }
        let mut cache = Cache::default();
        cache.register("long", "https://example.com/clip.mp4", size);
        cache.decoded("long", Ok(Decoded::Whole(packed)));
        cache.seen.insert("long".into(), true);
        cache.prepare(true, true);
        assert!(cache.entries["long"].clock.playing);
        assert!(cache.frame("long").is_some());
    }

    #[test]
    fn a_long_gifv_plays_at_its_drawn_size_with_a_few_pictures_in_memory() {
        let size = (360, 300);
        let mut colors = [[220, 40, 55]; 90];
        colors[45..].fill([40, 200, 70]);
        let encoded = crate::video_vod::synthetic_mp4(size.0, size.1, 30, &colors, 30).unwrap();
        let mut cache = Cache::default();
        let url = "https://example.com/long.mp4";
        cache.register("long", url, size);
        cache.fetched("long", encoded);
        cache.entries.get_mut("long").unwrap().fetched = true;
        let see = |cache: &mut Cache, focused: bool| {
            cache.register("long", url, size);
            cache.seen.insert("long".into(), true);
            cache.prepare(focused, true)
        };
        let job = see(&mut cache, true).decode.pop().unwrap();
        let decoded = decode_inline(&job.bytes, job.size, &job.ticket, job.streamed);
        assert!(matches!(decoded, Ok(Decoded::Streamed(..))));
        cache.finish_decode("long", &job.ticket, decoded);
        assert_eq!(cache.decoded_used(), (AHEAD + 2) * 360 * 300 * 4);

        let until = Instant::now() + Duration::from_secs(20);
        let mut indexes = Vec::new();
        // Past the end once: the second round follows the first.
        while indexes.windows(2).all(|pair| pair[0] <= pair[1]) {
            assert!(Instant::now() < until, "stopped at {:?}", indexes.last());
            let work = see(&mut cache, true);
            assert!(work.decode.is_empty() && work.deadline.is_some());
            if let Some((image, _)) = cache.frame("long") {
                assert_eq!((image.size(0).width.0, image.size(0).height.0), (360, 300));
                let index = cache.entries["long"].frame.as_ref().unwrap().0;
                let pixel = &image.as_bytes(0).unwrap()[..4];
                assert_eq!(pixel[1] > pixel[2], index >= 45, "picture {index}");
                if indexes.last() != Some(&index) {
                    indexes.push(index);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(indexes.len() > 10);

        // Covered for long, the decoder goes and the picture stays.
        see(&mut cache, false);
        let held = cache.frame("long").unwrap().0;
        let Some(Loaded::Streamed(stream)) = &cache.entries["long"].clip else {
            panic!("the clip is streamed");
        };
        let live = Arc::downgrade(&stream._ticket);
        cache.suspend();
        assert_eq!(live.strong_count(), 0);
        assert_eq!(cache.decoded_used(), 0);
        assert!(Arc::ptr_eq(&held, &cache.frame("long").unwrap().0));
        assert_eq!(see(&mut cache, true).decode.len(), 1);
    }

    /// Five short GIFs under each other, each nearly as large as a whole one may be: all of them play, also when the
    /// window comes back after a while and they are decoded again in another order.
    #[test]
    fn every_gifv_on_screen_plays_however_many_there_are() {
        let size = (400, 208);
        let encoded =
            crate::video_vod::synthetic_mp4(size.0, size.1, 15, &[[220, 40, 55]; 50], 15).unwrap();
        let keys = ["a", "b", "c", "d", "e"];
        let mut cache = Cache::default();
        let url = "https://example.com/clip.mp4";
        let see = |cache: &mut Cache| {
            for key in keys {
                cache.register(key, url, size);
                let entry = cache.entries.get_mut(key).unwrap();
                entry.fetched = true;
                entry
                    .encoded
                    .get_or_insert_with(|| Arc::new(encoded.clone()));
                cache.seen.insert(key.into(), true);
            }
            cache.prepare(true, true)
        };
        for _ in 0..2 {
            for _ in 0..6 {
                for job in see(&mut cache).decode {
                    let decoded = decode_inline(&job.bytes, job.size, &job.ticket, job.streamed);
                    cache.finish_decode(&job.key, &job.ticket, decoded);
                }
            }
            for key in keys {
                assert!(cache.entries[key].clip.is_some(), "{key} stands still");
            }
            assert!(cache.decoded_used() <= TOTAL_DECODED + EXTRA_STREAMED);
            cache.suspend();
        }
    }

    #[test]
    fn a_stream_that_stops_keeps_its_last_picture() {
        let mut cache = Cache::default();
        let job = begin(&mut cache, "bad", 2).decode.pop().unwrap();
        let timing = vec![Duration::from_millis(20); 4];
        cache.finish_decode("bad", &job.ticket, Ok(Decoded::Streamed(timing, 16)));
        begin(&mut cache, "bad", 2);
        let until = Instant::now() + Duration::from_secs(5);
        while !cache.entries["bad"].failed {
            assert!(Instant::now() < until);
            assert!(cache.frame("bad").is_none());
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(cache.decoded_used(), 0);
        assert!(begin(&mut cache, "bad", 2).decode.is_empty());
    }

    #[test]
    fn a_clip_frame_wakes_only_the_views_its_playing_clips_are_drawn_in() {
        let messages = EntityId::from(7u64);
        let mut cache = Cache::default();
        for key in ["a", "b", "paused"] {
            cache.register(key, "https://example.com/clip.mp4", (2, 2));
            cache.entries.get_mut(key).unwrap().view = Some(messages);
            cache.decoded(key, Ok(Decoded::Whole(clip())));
            if key != "paused" {
                cache.seen.insert(key.into(), true);
            }
        }
        cache.prepare(true, true);
        assert!(cache.entries["a"].clock.playing);
        assert!(!cache.entries["paused"].clock.playing);
        // Two clips in one view: that view once.
        assert_eq!(cache.playing_views(), Some(vec![messages]));
        assert_eq!(cache.view_of("a"), Some(Some(messages)));
        assert_eq!(cache.view_of("gone"), None);
        // A playing clip drawn where no view was known: the whole window.
        cache.entries.get_mut("b").unwrap().view = None;
        assert_eq!(cache.playing_views(), None);
        // Nothing playing: nothing to wake.
        let mut idle = Cache::default();
        idle.register("c", "https://example.com/clip.mp4", (2, 2));
        assert_eq!(idle.playing_views(), Some(Vec::new()));
    }

    #[test]
    fn a_gifv_plays_by_setting_focus_and_hover() {
        // Module 619517: on screen and focused, and either "Play GIFs when Discord is focused" or the pointer.
        for visible in [false, true] {
            for focused in [false, true] {
                for autoplay in [false, true] {
                    for hovered in [false, true] {
                        assert_eq!(
                            should_play(visible, focused, autoplay, hovered),
                            visible && focused && (autoplay || hovered),
                            "visible={visible} focused={focused} autoplay={autoplay} hovered={hovered}"
                        );
                    }
                }
            }
        }
        // The cases that matter: setting on plays without the pointer, setting off needs it, a blurred window never.
        assert!(should_play(true, true, true, false));
        assert!(!should_play(true, true, false, false));
        assert!(should_play(true, true, false, true));
        assert!(!should_play(true, false, true, true));
    }

    #[test]
    fn gifv_fetches_lazily_holds_paused_frame_and_retires_offscreen_resources() {
        let mut cache = Cache::default();
        cache.register("clip", "https://example.com/clip.mp4", (2, 2));
        assert!(cache.prepare(true, true).fetch.is_empty());
        cache.register("clip", "https://example.com/clip.mp4", (2, 2));
        cache.seen.insert("clip".into(), true);
        assert_eq!(cache.prepare(true, true).fetch.len(), 1);
        cache.decoded("clip", Ok(Decoded::Whole(clip())));
        cache.register("clip", "https://example.com/clip.mp4", (2, 2));
        cache.seen.insert("clip".into(), true);
        assert!(cache.prepare(true, true).fetch.is_empty());
        let first = cache.frame("clip").unwrap().0;
        cache.register("clip", "https://example.com/clip.mp4", (2, 2));
        cache.seen.insert("clip".into(), true);
        cache.prepare(false, true);
        assert!(!cache.entries["clip"].clock.playing);
        assert!(Arc::ptr_eq(&first, &cache.frame("clip").unwrap().0));
        cache.register("clip", "https://example.com/clip.mp4", (2, 2));
        let work = cache.prepare(true, true);
        assert_eq!(work.retired.len(), 1);
        assert!(cache.entries["clip"].clip.is_none());
        assert_eq!(cache.entries["clip"].bytes, 0);
        cache.prepare(true, true);
        assert!(cache.entries.is_empty());
    }

    fn begin(cache: &mut Cache, key: &str, side: u32) -> Preparation {
        cache.register(key, "https://example.com/loop.mp4", (side, side));
        let entry = cache.entries.get_mut(key).unwrap();
        entry.fetched = true;
        entry.encoded.get_or_insert_with(|| Arc::new(vec![1, 2, 3]));
        cache.seen.insert(key.into(), true);
        cache.prepare(true, true)
    }

    #[test]
    fn rapid_channel_changes_keep_both_decoder_slots_reserved_until_exit() {
        let mut cache = Cache::default();
        let first = begin(&mut cache, "same", 2).decode.pop().unwrap();
        let second = begin(&mut cache, "different", 2).decode.pop().unwrap();
        assert_eq!(first.ticket.strong_count(), 0);
        assert!(begin(&mut cache, "same", 2).decode.is_empty());
        assert_eq!(second.ticket.strong_count(), 0);
        for i in 0..50 {
            assert!(begin(&mut cache, &i.to_string(), 2).decode.is_empty());
        }
        assert_eq!(cache.in_flight, 2);
        assert!(
            cache
                .finish_decode("different", &second.ticket, Ok(Decoded::Whole(clip())))
                .1
                .is_none()
        );
        let third = begin(&mut cache, "same", 2).decode.pop().unwrap();
        assert_eq!(cache.in_flight, 2);
        cache.finish_decode("same", &first.ticket, Err("obsolete".into()));
        assert_eq!(cache.in_flight, 1);
        assert_eq!(third.ticket.strong_count(), 1);
        assert!(!cache.entries["same"].failed);
        cache.finish_decode("same", &third.ticket, Ok(Decoded::Whole(clip())));
        assert_eq!(cache.in_flight, 0);
        assert!(cache.entries["same"].clip.is_some());
    }

    #[test]
    fn resize_and_pause_discard_stale_success_and_resume_without_a_download() {
        let mut cache = Cache::default();
        let small = begin(&mut cache, "a", 2).decode.pop().unwrap();
        let large = begin(&mut cache, "a", 4).decode.pop().unwrap();
        assert_eq!(large.size, (4, 4));
        cache.finish_decode("a", &small.ticket, Ok(Decoded::Whole(clip())));
        assert!(cache.entries["a"].clip.is_none());
        cache.register("a", "https://example.com/loop.mp4", (4, 4));
        cache.seen.insert("a".into(), true);
        cache.prepare(false, true);
        assert_eq!(large.ticket.strong_count(), 0);
        cache.finish_decode("a", &large.ticket, Ok(Decoded::Whole(clip())));
        assert!(cache.entries["a"].clip.is_none());
        let next = begin(&mut cache, "a", 4).decode.pop().unwrap();
        cache.finish_decode("a", &next.ticket, Ok(Decoded::Whole(clip())));
        assert!(begin(&mut cache, "a", 4).decode.is_empty());
        let (painted, _) = cache.frame("a").unwrap();
        assert_eq!(cache.decoded_used(), 16);
        let shown = cache.last_visible.unwrap();
        cache.suspend_if_idle(shown + Duration::from_secs(2));
        assert_eq!(cache.decoded_used(), 16);
        assert!(cache.entries["a"].clock.playing);
        cache.suspend_if_idle(shown + Duration::from_secs(31));
        assert_eq!(cache.decoded_used(), 0);
        assert!(!cache.entries["a"].clock.playing);
        assert!(Arc::ptr_eq(&painted, &cache.frame("a").unwrap().0));
        let work = begin(&mut cache, "a", 4);
        assert!(work.fetch.is_empty());
        assert_eq!(work.decode.len(), 1);
        cache.finish_decode("a", &work.decode[0].ticket, Ok(Decoded::Whole(clip())));
        begin(&mut cache, "a", 4);
        assert!(cache.entries["a"].clock.playing);
        assert!(Arc::ptr_eq(&painted, &cache.frame("a").unwrap().0));
    }

    #[test]
    fn gifv_decode_jobs_and_total_frame_memory_are_bounded() {
        let mut cache = Cache::default();
        for index in 0..3 {
            let key = index.to_string();
            cache.register(&key, "https://example.com/clip.mp4", (2, 2));
            cache.entries.get_mut(&key).unwrap().encoded = Some(Arc::new(vec![]));
            cache.seen.insert(key, true);
        }
        assert_eq!(cache.prepare(true, true).decode.len(), 2);
        cache.decoded("0", Ok(Decoded::Whole(clip())));
        // Playing clips are kept: a clip that does not fit waits instead of failing.
        cache.seen.insert("0".into(), true);
        let mut big = clip();
        big.bytes = TOTAL_DECODED;
        cache.decoded("1", Ok(Decoded::Whole(big)));
        assert!(!cache.entries["1"].failed);
        assert!(cache.entries["1"].clip.is_none());
        assert!(cache.entries["1"].waiting);
        // A clip that could never fit fails.
        let mut huge = clip();
        huge.bytes = TOTAL_DECODED + 1;
        cache.decoded("1", Ok(Decoded::Whole(huge)));
        assert!(cache.entries["1"].whole_failed && !cache.entries["1"].failed);
        cache.decoded("1", Err("no decoder".into()));
        assert!(cache.entries["1"].failed);
    }

    #[test]
    fn gifv_decodes_in_flight_count_toward_the_cap_and_off_screen_clips_make_room() {
        let mut cache = Cache::default();
        for key in ["a", "b", "c"] {
            cache.register(key, "https://example.com/clip.mp4", (2, 2));
            cache.entries.get_mut(key).unwrap().encoded = Some(Arc::new(vec![]));
            cache.seen.insert(key.into(), true);
        }
        // Another clip already holds nearly everything: no whole one starts while it plays.
        cache.register("held", "https://example.com/clip.mp4", (2, 2));
        let held = cache.entries.get_mut("held").unwrap();
        held.bytes = TOTAL_DECODED - DECODE_RESERVE + 1;
        held.clip = Clip::from_frames(clip().frames).map(Loaded::Whole);
        cache.seen.insert("held".into(), true);
        let work = cache.prepare(true, true);
        assert_eq!(work.decode.len(), 2);
        for job in work.decode {
            assert!(job.streamed);
            cache.entries.get_mut(&job.key).unwrap().decoding = None;
            cache.in_flight -= 1;
        }
        // Scrolled off, its clip goes and the waiting clips start whole (two at a time).
        for key in ["a", "b", "c"] {
            cache.register(key, "https://example.com/clip.mp4", (2, 2));
            cache.seen.insert(key.into(), true);
        }
        cache.register("held", "https://example.com/clip.mp4", (2, 2));
        let work = cache.prepare(true, true);
        assert_eq!(work.decode.len(), 2);
        assert!(work.decode.iter().all(|job| !job.streamed));
        assert!(cache.entries["held"].clip.is_none());
        // A finished decode that overflows evicts clips that are off screen instead of failing.
        for job in work.decode {
            cache.entries.get_mut(&job.key).unwrap().decoding = None;
            cache.finish_decode(&job.key, &job.ticket, Err("cancelled".into()));
        }
        assert_eq!(cache.in_flight, 0);
        let mut first = clip();
        first.bytes = TOTAL_DECODED - 4;
        cache.decoded("a", Ok(Decoded::Whole(first)));
        cache.seen.clear();
        cache.visible.clear();
        cache.seen.insert("b".into(), true);
        let mut second = clip();
        second.bytes = 16;
        cache.decoded("b", Ok(Decoded::Whole(second)));
        assert!(cache.entries["a"].clip.is_none());
        assert!(cache.entries["b"].clip.is_some());
        assert!(!cache.entries["b"].failed);
    }

    #[test]
    fn gifv_downloads_wait_for_room_and_failed_ones_retry_on_the_next_view() {
        let mut cache = Cache::default();
        cache.register("old", "https://example.com/old.mp4", (2, 2));
        cache.entries.get_mut("old").unwrap().encoded = Some(Arc::new(vec![0; TOTAL_ENCODED - 10]));
        cache.seen.insert("old".into(), true);
        cache.register("new", "https://example.com/new.mp4", (2, 2));
        cache.entries.get_mut("new").unwrap().fetched = true;
        cache.fetched("new", vec![0; 100]);
        assert!(cache.entries["new"].encoded.is_none());
        assert!(cache.entries["new"].waiting && !cache.entries["new"].failed);
        // Once "old" is off screen its download makes room.
        cache.seen.clear();
        cache.visible.clear();
        cache.fetched("new", vec![0; 100]);
        assert!(cache.entries["new"].encoded.is_some());
        assert!(cache.entries["old"].encoded.is_none());
        // An oversize download shows its poster for good.
        cache.fetched("new", vec![0; crate::video_clip::MAX_ENCODED + 1]);
        assert!(cache.entries["new"].failed);
        // One failed download is tried again when the embed is next seen; the second failure is final.
        cache.register("gone", "https://example.com/gone.mp4", (2, 2));
        cache.entries.get_mut("gone").unwrap().fetched = true;
        cache.fetch_failed("gone");
        assert!(!cache.entries["gone"].failed && cache.entries["gone"].retry_on_view);
        cache.register("gone", "https://example.com/gone.mp4", (2, 2));
        cache.seen.insert("gone".into(), true);
        cache.prepare(true, true);
        assert!(
            cache.entries["gone"].fetched,
            "no retry while it stays on screen"
        );
        cache.register("gone", "https://example.com/gone.mp4", (2, 2));
        cache.prepare(true, true);
        assert!(!cache.entries["gone"].fetched);
        cache.fetch_failed("gone");
        assert!(cache.entries["gone"].failed);
    }

    #[test]
    fn gifv_only_plays_while_visible_and_focused_with_autoplay_or_hover() {
        assert!(supported_dimensions(6016, 3384));
        assert!(supported_dimensions(3384, 6016));
        assert!(!supported_dimensions(6017, 3384));
        assert!(!supported_dimensions(4000, 4000));
        assert!(should_play(true, true, true, false));
        assert!(should_play(true, true, false, true));
        assert!(!should_play(false, true, true, true));
        assert!(!should_play(true, false, true, true));
        assert!(!should_play(true, true, false, false));
        assert_ne!(
            key(1, 0, "https://example.com/a.mp4"),
            key(1, 0, "https://example.com/b.mp4")
        );
    }

    #[test]
    fn scrolled_off_gifv_reuses_cached_encoded_bytes_without_refetching() {
        let mut cache = Cache::default();
        cache.register("off", "https://example.com/off.mp4", (2, 2));
        cache.seen.insert("off".into(), true);
        let work = cache.prepare(true, true);
        assert_eq!(work.fetch.len(), 1);
        cache.fetched("off", vec![1, 2, 3, 4]);
        // Scroll off: entry is dropped, but encoded bytes remain stashed in encoded_cache.
        cache.prepare(true, true);
        assert!(!cache.entries.contains_key("off"));
        assert!(cache.encoded_cache.contains_key("off"));
        // Scrolling back in reuses the stashed bytes without issuing another fetch.
        cache.register("off", "https://example.com/off.mp4", (2, 2));
        cache.seen.insert("off".into(), true);
        let work = cache.prepare(true, true);
        assert!(work.fetch.is_empty());
        assert_eq!(work.decode.len(), 1);
    }
}
