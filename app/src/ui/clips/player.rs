//! Playback and stills of one clip file for the editor, off the interface thread.
//!
//! One thread reads the file, keeps its video as access units and answers commands: show the picture at a time, play
//! from a time to a time at the clip's own pace, and cut the timeline's thumbnails. Pictures are decoded through the
//! VOD H.264 decoder (`Decoder::new_vod()`, D3D11VA hardware with automatic CPU fallback and reorder depth `0` for
//! monotonic I/P clip tracks) and scaled to the size they are drawn at before leaving the thread. The interface polls
//! [`Shared`] while it plays; nothing here waits for it.
//!
//! The official editor plays the file through a `<video>` element and cuts the strip with a worker that seeks it
//! (module 923904); here the decoder seeks by keyframe and feeds forward, and a seek inside the group of pictures it
//! is already in continues from where it stands instead of starting over.
use dc_clips::mp4;
use dc_clips::preview::{self, Unit};
use dc_media::Picture;
use dc_media::decode::{DecodeError, Decoder};
use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Poll for UI commands every N decoded access units while sweeping a GOP for timeline strip thumbnails.
const STRIP_YIELD_EVERY: usize = 4;
/// Strip tiles at or below this device-pixel height use fast nearest scaling instead of full-frame area averaging.
const FAST_THUMB_MAX_HEIGHT: u32 = 128;
/// Playback frames larger than 720p use fast nearest scaling so 1440p60 playback stays fluid.
const FAST_PLAY_PIXEL_THRESHOLD: u32 = 1280 * 720;
/// Lag beyond which playback jumps ahead to a future sync keyframe instead of decoding obsolete P-frames.
const CATCHUP_LAG_MS: u64 = 250;
/// Maximum wall-clock gap between presented playback frames even while running late.
const MAX_FRAME_GAP: Duration = Duration::from_millis(66);
/// Maximum consecutive late playback frames that may be skipped before presenting one anyway.
const MAX_SKIPPED_FRAMES: u32 = 4;

/// A decoded picture ready to draw: BGRA, as the renderer takes it.
pub(in crate::ui) struct Frame {
    /// The picture's start in the clip, milliseconds.
    pub ms: u64,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    /// Which request it answers: a newer request makes older pictures stale.
    pub serial: u64,
}

/// One cell of the timeline's strip.
pub(in crate::ui) struct Thumb {
    pub slot: usize,
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// What the file turned out to hold, known once it is read.
pub(in crate::ui) struct Loaded {
    pub units: Arc<Vec<Unit>>,
    pub duration_ms: u64,
    pub width: u32,
    pub height: u32,
    /// The audio track names (`application`, `voice`, `{userId}:voice`) with their packet counts.
    pub tracks: Vec<(String, u32)>,
}

pub(super) enum Command {
    /// The picture at `ms`.
    Seek {
        ms: u64,
        serial: u64,
    },
    /// Play from `from` and stop before `to`.
    Play {
        from: u64,
        to: u64,
        serial: u64,
    },
    Pause,
    /// The largest size a picture is drawn at, in device pixels.
    Size {
        width: u32,
        height: u32,
    },
    /// The strip: one thumbnail per time, `height` device pixels tall.
    Thumbs {
        times: Vec<u64>,
        height: u32,
    },
    Quit,
}

#[derive(Default)]
pub(in crate::ui) struct Shared {
    pub loaded: OnceLock<Loaded>,
    /// Decoded mono 48 kHz samples per track name, populated asynchronously off the video-open path.
    pub audio_tracks: OnceLock<Vec<(String, Vec<f32>)>>,
    pub failed: Mutex<Option<String>>,
    pub frame: Mutex<Option<Frame>>,
    pub thumbs: Mutex<Vec<Thumb>>,
    /// Set when a play reached its end or was cut off: the time of the last picture shown.
    pub ended: AtomicBool,
    /// Pictures decoded in all, for the harness and the cost measurement.
    pub decoded: AtomicU64,
    pub playing: AtomicBool,
}

pub(in crate::ui) struct Player {
    pub shared: Arc<Shared>,
    commands: Sender<Command>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Player {
    /// Starts reading `path` and optionally decodes `initial_seek_ms` right away (with serial `1`)
    /// before waiting for UI commands, so the first video frame appears immediately on open.
    pub(super) fn open_at(path: &Path, size: (u32, u32), initial_seek_ms: Option<u64>) -> Self {
        let (commands, receiver) = mpsc::channel();
        let shared = Arc::new(Shared::default());
        let thread = {
            let shared = shared.clone();
            let path = path.to_path_buf();
            std::thread::Builder::new()
                .name("clip-player".into())
                .spawn(move || run(&path, &receiver, &shared, size, initial_seek_ms))
                .ok()
        };
        Self {
            shared,
            commands,
            thread,
        }
    }

    pub(super) fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Quit);
        // The thread ends on its own; a clip still being read finishes first, so nothing waits for it here.
        drop(self.thread.take());
    }
}

/// Reads the file into video units and raw encoded audio tracks (Opus decoding happens asynchronously).
fn load(path: &Path) -> Result<(Loaded, Vec<mp4::AudioInput>), String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut reader = std::io::BufReader::with_capacity(1 << 20, file);
    let clip = mp4::read_clip(&mut reader).map_err(|error| error.to_string())?;
    let (units, duration_ms) = preview::units(&clip);
    if units.is_empty() {
        return Err("the clip has no video".to_owned());
    }
    let loaded = Loaded {
        duration_ms,
        width: clip.video.info.width,
        height: clip.video.info.height,
        tracks: clip
            .audio
            .iter()
            .map(|track| (track.name.clone(), track.packets.len() as u32))
            .collect(),
        units: Arc::new(units),
    };
    Ok((loaded, clip.audio))
}

#[inline]
fn pts_100ns(start_ms: u64) -> i64 {
    i64::try_from(start_ms)
        .unwrap_or(i64::MAX)
        .saturating_mul(10_000)
}

#[inline]
fn pts_to_ms(pts: i64) -> u64 {
    (pts / 10_000).max(0) as u64
}

/// A VOD decoder fed unit by unit: it remembers the last unit it was given so a seek forward inside the same group of
/// pictures continues instead of decoding from the keyframe again.
struct Feeder {
    decoder: Decoder,
    fed: Option<usize>,
    /// True after any unit is fed or drained since init/flush so the next GOP seek calls `flush_vod()`.
    needs_flush: bool,
}

impl Feeder {
    fn new() -> Option<Self> {
        let mut decoder = Decoder::new_vod().ok()?;
        decoder.set_vod_reorder(0);
        Some(Self {
            decoder,
            fed: None,
            needs_flush: false,
        })
    }

    fn reset(&mut self) -> bool {
        self.fed = None;
        if !self.needs_flush {
            return true;
        }
        if self.decoder.flush_vod().is_ok() {
            self.decoder.set_vod_reorder(0);
            self.needs_flush = false;
            return true;
        }
        match Decoder::new_vod() {
            Ok(mut decoder) => {
                decoder.set_vod_reorder(0);
                self.decoder = decoder;
                self.needs_flush = false;
                true
            }
            Err(_) => false,
        }
    }

    fn feed_unit(&mut self, unit: &Unit) -> Result<Vec<(i64, Picture)>, DecodeError> {
        self.needs_flush = true;
        match self.decoder.decode_vod(&unit.data, pts_100ns(unit.start_ms)) {
            Ok(frames) => Ok(frames),
            Err(error) => {
                self.fed = None;
                self.needs_flush = true;
                Err(error)
            }
        }
    }

    fn drain(&mut self) -> Vec<(i64, Picture)> {
        self.fed = None;
        if !self.needs_flush {
            return Vec::new();
        }
        // `finish_vod()` ends the transform stream; the next use must flush before feeding a keyframe.
        self.needs_flush = true;
        self.decoder.finish_vod().unwrap_or_default()
    }

    fn feed_range(
        &mut self,
        units: &[Unit],
        from: usize,
        to_inclusive: usize,
    ) -> (Option<(i64, Picture)>, bool) {
        let mut best: Option<(i64, Picture)> = None;
        for (offset, unit) in units[from..=to_inclusive].iter().enumerate() {
            match self.feed_unit(unit) {
                Ok(frames) => {
                    for (pts, picture) in frames {
                        if best.as_ref().is_none_or(|(prev, _)| pts >= *prev) {
                            best = Some((pts, picture));
                        }
                    }
                    self.fed = Some(from + offset);
                }
                Err(_) => return (best, true),
            }
        }
        (best, false)
    }

    /// The picture of unit `index`, feeding from the keyframe (or continuing forward in the same GOP).
    /// Drains buffered VOD pictures when the transform has not yet emitted `index`'s timestamp.
    fn picture_at(&mut self, units: &[Unit], index: usize) -> Option<Picture> {
        if units.is_empty() || index >= units.len() {
            return None;
        }
        let key = preview::keyframe_for(units, units[index].start_ms);
        let continuing = matches!(self.fed, Some(fed) if fed < index && fed >= key);
        let from = if continuing {
            self.fed? + 1
        } else {
            if !self.reset() {
                return None;
            }
            key
        };
        let (mut best, failed) = self.feed_range(units, from, index);
        if failed && continuing && self.reset() {
            let (retry_best, _) = self.feed_range(units, key, index);
            best = retry_best;
        }
        let target_pts = pts_100ns(units[index].start_ms);
        let need_drain = best.as_ref().is_none_or(|(pts, _)| *pts < target_pts);
        if need_drain && self.fed.is_some() {
            for (pts, picture) in self.drain() {
                if best.as_ref().is_none_or(|(prev, _)| pts >= *prev) {
                    best = Some((pts, picture));
                }
            }
        }
        best.map(|(_, picture)| picture)
    }

    /// Primes the decoder through `first` for continuous playback without ending the stream via `finish_vod()`, so
    /// subsequent P-frames (`first + 1..`) decode without re-seeking.
    fn prime_for_play(&mut self, units: &[Unit], first: usize) -> Option<(u64, Picture)> {
        if units.is_empty() || first >= units.len() || self.fed == Some(first) {
            return None;
        }
        let key = preview::keyframe_for(units, units[first].start_ms);
        let continuing = matches!(self.fed, Some(fed) if fed < first && fed >= key);
        let from = if continuing {
            self.fed? + 1
        } else {
            if !self.reset() {
                return None;
            }
            key
        };
        let (mut best, failed) = self.feed_range(units, from, first);
        if failed && continuing && self.reset() {
            let (retry_best, _) = self.feed_range(units, key, first);
            best = retry_best;
        }
        let target_pts = pts_100ns(units[first].start_ms);
        best.filter(|(pts, _)| *pts >= target_pts)
            .map(|(pts, picture)| (pts_to_ms(pts), picture))
    }
}

fn to_frame_crisp(picture: &Picture, size: (u32, u32), ms: u64, serial: u64) -> Option<Frame> {
    let (width, height, bgra) = preview::scaled_bgra_area(picture, size.0, size.1)?;
    Some(Frame {
        ms,
        width,
        height,
        bgra,
        serial,
    })
}

fn to_frame_play(picture: &Picture, size: (u32, u32), ms: u64, serial: u64) -> Option<Frame> {
    let (width, height, bgra) =
        if picture.width.saturating_mul(picture.height) > FAST_PLAY_PIXEL_THRESHOLD {
            preview::scaled_bgra(picture, size.0, size.1)?
        } else {
            preview::scaled_bgra_area(picture, size.0, size.1)?
        };
    Some(Frame {
        ms,
        width,
        height,
        bgra,
        serial,
    })
}

fn make_thumb(picture: &Picture, slot: usize, height: u32) -> Option<Thumb> {
    let aspect = f64::from(picture.width) / f64::from(picture.height.max(1));
    let width = (f64::from(height) * aspect).ceil().max(1.0) as u32;
    let (out_width, out_height, bgra) = if height <= FAST_THUMB_MAX_HEIGHT {
        preview::scaled_bgra(picture, width, height)?
    } else {
        preview::scaled_bgra_area(picture, width, height)?
    };
    Some(Thumb {
        slot,
        width: out_width,
        height: out_height,
        bgra,
    })
}

#[derive(Clone, Copy, Debug)]
struct StripJob {
    slot: usize,
    unit_index: usize,
    key_index: usize,
}

/// Lazy forward-sweep thumbnail generator: holds a second `Feeder` only while strip tiles are pending, walks each GOP
/// strictly once without mid-GOP EOS drains, and yields cooperatively to incoming player commands.
struct StripState {
    feeder: Option<Feeder>,
    pending: VecDeque<StripJob>,
    in_flight: VecDeque<StripJob>,
    height: u32,
    active_gop: Option<usize>,
    last_emitted: Option<(i64, Picture)>,
}

impl Default for StripState {
    fn default() -> Self {
        Self {
            feeder: None,
            pending: VecDeque::new(),
            in_flight: VecDeque::new(),
            height: 56,
            active_gop: None,
            last_emitted: None,
        }
    }
}

impl StripState {
    fn has_work(&self) -> bool {
        !self.pending.is_empty() || !self.in_flight.is_empty()
    }

    fn release_if_idle(&mut self) {
        if !self.has_work() {
            self.active_gop = None;
            self.last_emitted = None;
            self.feeder = None;
        }
    }

    fn schedule(&mut self, units: &[Unit], times: Vec<u64>, height: u32) {
        self.height = height.max(1);
        self.in_flight.clear();
        self.active_gop = None;
        self.last_emitted = None;
        if units.is_empty() || times.is_empty() {
            self.pending.clear();
            self.feeder = None;
            return;
        }
        let mut jobs: Vec<StripJob> = times
            .into_iter()
            .enumerate()
            .map(|(slot, ms)| {
                let unit_index = preview::unit_at(units, ms);
                let key_index = preview::keyframe_for(units, units[unit_index].start_ms);
                StripJob {
                    slot,
                    unit_index,
                    key_index,
                }
            })
            .collect();
        jobs.sort_by_key(|job| (job.key_index, job.unit_index, job.slot));
        self.pending = jobs.into();
    }

    fn emit_ready(&mut self, units: &[Unit], pts: i64, picture: &Picture, shared: &Shared) {
        let mut ready = Vec::new();
        while self
            .in_flight
            .front()
            .is_some_and(|job| pts_100ns(units[job.unit_index].start_ms) <= pts)
        {
            let job = self.in_flight.pop_front().unwrap();
            if let Some(thumb) = make_thumb(picture, job.slot, self.height) {
                ready.push(thumb);
            }
        }
        if !ready.is_empty() {
            shared.thumbs.lock().unwrap().extend(ready);
        }
    }

    fn flush_remaining_with_last(&mut self, shared: &Shared) {
        if let Some((_, ref picture)) = self.last_emitted {
            let mut ready = Vec::new();
            while let Some(job) = self.in_flight.pop_front() {
                if let Some(thumb) = make_thumb(picture, job.slot, self.height) {
                    ready.push(thumb);
                }
            }
            if !ready.is_empty() {
                shared.thumbs.lock().unwrap().extend(ready);
            }
        } else {
            self.in_flight.clear();
        }
    }

    /// Advances strip generation through the next pending target (or drains at the end of a GOP).
    /// Returns `(units_fed, interrupting_command)`.
    fn step(
        &mut self,
        units: &[Unit],
        receiver: &Receiver<Command>,
        shared: &Shared,
    ) -> (usize, Option<Command>) {
        if !self.has_work() {
            self.release_if_idle();
            return (0, None);
        }
        if self.feeder.is_none() {
            let Some(feeder) = Feeder::new() else {
                self.pending.clear();
                self.in_flight.clear();
                self.active_gop = None;
                self.last_emitted = None;
                return (0, None);
            };
            self.feeder = Some(feeder);
        }

        let gop_key = match self.active_gop {
            Some(key) => key,
            None => {
                let Some(front) = self.pending.front().copied() else {
                    self.release_if_idle();
                    return (0, None);
                };
                if !self.feeder.as_mut().unwrap().reset() {
                    self.pending.clear();
                    self.release_if_idle();
                    return (0, None);
                }
                self.active_gop = Some(front.key_index);
                self.last_emitted = None;
                front.key_index
            }
        };

        if let Some(next_target) = self
            .pending
            .front()
            .filter(|job| job.key_index == gop_key)
            .map(|job| job.unit_index)
        {
            let start_unit = match self.feeder.as_ref().unwrap().fed {
                Some(fed) if fed >= gop_key => fed + 1,
                _ => gop_key,
            };
            if start_unit > next_target
                && let Some(job) = self.pending.pop_front()
            {
                let target_pts = pts_100ns(units[job.unit_index].start_ms);
                if let Some((pts, ref picture)) = self.last_emitted
                    && pts >= target_pts
                {
                    if let Some(thumb) = make_thumb(picture, job.slot, self.height) {
                        shared.thumbs.lock().unwrap().push(thumb);
                    }
                } else {
                    self.in_flight.push_back(job);
                }
                return (0, None);
            }

            let mut fed_count = 0usize;
            for i in start_unit..=next_target {
                let feed_result = {
                    let feeder = self.feeder.as_mut().unwrap();
                    let result = feeder.feed_unit(&units[i]);
                    if result.is_ok() {
                        feeder.fed = Some(i);
                    }
                    result
                };
                fed_count += 1;
                match feed_result {
                    Ok(frames) => {
                        while self
                            .pending
                            .front()
                            .is_some_and(|job| job.key_index == gop_key && job.unit_index == i)
                        {
                            self.in_flight.push_back(self.pending.pop_front().unwrap());
                        }
                        for (pts, picture) in frames {
                            self.emit_ready(units, pts, &picture, shared);
                            self.last_emitted = Some((pts, picture));
                        }
                    }
                    Err(_) => {
                        self.flush_remaining_with_last(shared);
                        while self
                            .pending
                            .front()
                            .is_some_and(|job| job.key_index == gop_key)
                        {
                            self.pending.pop_front();
                        }
                        self.active_gop = None;
                        self.last_emitted = None;
                        self.release_if_idle();
                        return (fed_count, None);
                    }
                }
                if fed_count.is_multiple_of(STRIP_YIELD_EVERY) {
                    match receiver.try_recv() {
                        Ok(command) => return (fed_count, Some(command)),
                        Err(TryRecvError::Disconnected) => return (fed_count, Some(Command::Quit)),
                        Err(TryRecvError::Empty) => {}
                    }
                }
            }
            return (fed_count, None);
        }

        // All target units inside `gop_key` have been fed: drain once at the GOP boundary if any are still buffered.
        if !self.in_flight.is_empty() {
            let drained = self.feeder.as_mut().unwrap().drain();
            for (pts, picture) in drained {
                self.emit_ready(units, pts, &picture, shared);
                self.last_emitted = Some((pts, picture));
            }
            self.flush_remaining_with_last(shared);
        }
        self.active_gop = None;
        self.last_emitted = None;
        self.release_if_idle();
        (0, None)
    }
}

fn should_present_frame(late: bool, since_presented: Duration, skipped: u32) -> bool {
    !late || since_presented >= MAX_FRAME_GAP || skipped >= MAX_SKIPPED_FRAMES
}

fn future_sync_keyframe(
    units: &[Unit],
    after_index: usize,
    to_ms: u64,
    clock_clip_ms: u64,
) -> Option<usize> {
    let start = after_index.checked_add(1)?;
    if start >= units.len() {
        return None;
    }
    units[start..]
        .iter()
        .enumerate()
        .rev()
        .find(|(_, unit)| unit.sync && unit.start_ms < to_ms && unit.start_ms <= clock_clip_ms)
        .map(|(offset, _)| start + offset)
}

fn next_sync_keyframe(units: &[Unit], after_index: usize, to_ms: u64) -> Option<usize> {
    let start = after_index.checked_add(1)?;
    if start >= units.len() {
        return None;
    }
    units[start..]
        .iter()
        .enumerate()
        .find(|(_, unit)| unit.sync && unit.start_ms < to_ms)
        .map(|(offset, _)| start + offset)
}

fn next_unit_due_ms(units: &[Unit], pic_ms: u64, origin: u64) -> u64 {
    let at = preview::unit_at(units, pic_ms);
    units
        .get(at + 1)
        .map_or(u64::MAX, |unit| unit.start_ms.saturating_sub(origin))
}

fn poll_command(receiver: &Receiver<Command>, size: &mut (u32, u32)) -> ControlFlow<Option<Command>> {
    loop {
        match receiver.try_recv() {
            Ok(Command::Pause) => return ControlFlow::Break(None),
            Ok(Command::Size { width, height }) => *size = (width.max(1), height.max(1)),
            Ok(other) => return ControlFlow::Break(Some(other)),
            Err(TryRecvError::Empty) => return ControlFlow::Continue(()),
            Err(TryRecvError::Disconnected) => return ControlFlow::Break(Some(Command::Quit)),
        }
    }
}

fn wait_until_due(
    receiver: &Receiver<Command>,
    clock: Instant,
    due: Duration,
    size: &mut (u32, u32),
) -> ControlFlow<Option<Command>> {
    loop {
        let received = match due.checked_sub(clock.elapsed()) {
            Some(left) if !left.is_zero() => receiver.recv_timeout(left),
            _ => receiver.try_recv().map_err(|error| match error {
                TryRecvError::Empty => mpsc::RecvTimeoutError::Timeout,
                TryRecvError::Disconnected => mpsc::RecvTimeoutError::Disconnected,
            }),
        };
        match received {
            Ok(Command::Pause) => return ControlFlow::Break(None),
            Ok(Command::Size { width, height }) => *size = (width.max(1), height.max(1)),
            Ok(other) => return ControlFlow::Break(Some(other)),
            Err(mpsc::RecvTimeoutError::Timeout) => return ControlFlow::Continue(()),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return ControlFlow::Break(Some(Command::Quit));
            }
        }
    }
}

fn run(
    path: &std::path::Path,
    receiver: &Receiver<Command>,
    shared: &Arc<Shared>,
    mut size: (u32, u32),
    initial_seek_ms: Option<u64>,
) {
    let (loaded, raw_audio) = match load(path) {
        Ok(res) => res,
        Err(error) => {
            *shared.failed.lock().unwrap() = Some(error);
            return;
        }
    };
    let units = loaded.units.clone();
    let _ = shared.loaded.set(loaded);

    // Decode Opus audio tracks asynchronously off the critical path so video frame 0 appears immediately.
    if raw_audio.is_empty() {
        let _ = shared.audio_tracks.set(Vec::new());
    } else {
        let audio_shared = shared.clone();
        let _ = std::thread::Builder::new()
            .name("clip-audio-decode".into())
            .spawn(move || {
                let decoded: Vec<(String, Vec<f32>)> = raw_audio
                    .into_iter()
                    .map(|track| {
                        let pcm = dc_clips::audio::decode_track_mono(
                            track.channels,
                            track.pre_skip,
                            &track.packets,
                        );
                        (track.name, pcm)
                    })
                    .collect();
                let _ = audio_shared.audio_tracks.set(decoded);
            });
    }

    let Some(mut main) = Feeder::new() else {
        *shared.failed.lock().unwrap() = Some("no H.264 decoder".to_owned());
        return;
    };

    if let Some(seek_ms) = initial_seek_ms {
        let index = preview::unit_at(&units, seek_ms);
        if let Some(picture) = main.picture_at(&units, index) {
            shared.decoded.fetch_add(1, Ordering::Relaxed);
            if let Some(frame) = to_frame_crisp(&picture, size, units[index].start_ms, 1) {
                *shared.frame.lock().unwrap() = Some(frame);
            }
        }
    }
    let mut strip = StripState::default();
    let mut queued: Option<Command> = None;
    loop {
        let command = match queued.take() {
            Some(command) => command,
            None => match receiver.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Disconnected) => return,
                Err(TryRecvError::Empty) => {
                    if strip.has_work() {
                        let (_, interrupted) = strip.step(&units, receiver, shared);
                        queued = interrupted;
                        continue;
                    }
                    strip.release_if_idle();
                    match receiver.recv() {
                        Ok(command) => command,
                        Err(_) => return,
                    }
                }
            },
        };
        match command {
            Command::Quit => return,
            Command::Size { width, height } => size = (width.max(1), height.max(1)),
            Command::Pause => shared.playing.store(false, Ordering::Relaxed),
            Command::Thumbs { times, height } => {
                shared.thumbs.lock().unwrap().clear();
                strip.schedule(&units, times, height);
            }
            Command::Seek { ms, serial } => {
                // Only the newest seek of a burst is shown.
                let mut ms = ms;
                let mut serial = serial;
                loop {
                    match receiver.try_recv() {
                        Ok(Command::Seek {
                            ms: newer,
                            serial: newer_serial,
                        }) => {
                            ms = newer;
                            serial = newer_serial;
                        }
                        Ok(Command::Size { width, height }) => {
                            size = (width.max(1), height.max(1));
                        }
                        Ok(other) => {
                            queued = Some(other);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                let index = preview::unit_at(&units, ms);
                if let Some(picture) = main.picture_at(&units, index) {
                    shared.decoded.fetch_add(1, Ordering::Relaxed);
                    if let Some(frame) =
                        to_frame_crisp(&picture, size, units[index].start_ms, serial)
                    {
                        *shared.frame.lock().unwrap() = Some(frame);
                    }
                }
            }
            Command::Play { from, to, serial } => {
                shared.ended.store(false, Ordering::Relaxed);
                shared.playing.store(true, Ordering::Relaxed);
                queued = play(
                    &units,
                    &mut main,
                    receiver,
                    shared,
                    &mut size,
                    (from, to),
                    serial,
                );
                shared.playing.store(false, Ordering::Relaxed);
            }
        }
    }
}

/// Plays `range` against the clock. Returns the command that interrupted it, if one did.
fn play(
    units: &[Unit],
    feeder: &mut Feeder,
    receiver: &Receiver<Command>,
    shared: &Shared,
    size: &mut (u32, u32),
    range: (u64, u64),
    serial: u64,
) -> Option<Command> {
    if units.is_empty() {
        shared.ended.store(true, Ordering::Relaxed);
        return None;
    }
    let (from, to) = range;
    let first = preview::unit_at(units, from);
    let origin = units[first].start_ms;
    let mut presented_any = false;
    let mut last_presented = Instant::now();
    let mut skipped = 0u32;

    // Catch up silently through the first picture without draining EOS, then start the clock.
    if let Some((ms, picture)) = feeder.prime_for_play(units, first)
        && let Some(frame) = to_frame_play(&picture, *size, ms.max(origin), serial)
    {
        *shared.frame.lock().unwrap() = Some(frame);
        presented_any = true;
        last_presented = Instant::now();
    }

    let clock = Instant::now();
    let mut index = if feeder.fed.is_some() {
        first + 1
    } else {
        match next_sync_keyframe(units, first, to) {
            Some(kf) if feeder.reset() => kf,
            _ => units.len(),
        }
    };

    while index < units.len() && units[index].start_ms < to {
        let elapsed_ms = clock.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let clock_clip_ms = origin.saturating_add(elapsed_ms);
        if clock_clip_ms > units[index].start_ms.saturating_add(CATCHUP_LAG_MS)
            && let Some(kf) = future_sync_keyframe(units, index, to, clock_clip_ms)
        {
            if !feeder.reset() {
                break;
            }
            index = kf;
        }
        let frames = match feeder.feed_unit(&units[index]) {
            Ok(frames) => {
                feeder.fed = Some(index);
                shared.decoded.fetch_add(1, Ordering::Relaxed);
                frames
            }
            Err(_) => {
                if let Some(kf) = next_sync_keyframe(units, index, to)
                    && feeder.reset()
                {
                    index = kf;
                    continue;
                }
                break;
            }
        };
        if frames.is_empty() {
            if let ControlFlow::Break(interrupted) = poll_command(receiver, size) {
                return interrupted;
            }
        } else {
            for (pts, picture) in frames {
                let pic_ms = pts_to_ms(pts);
                if pic_ms < origin || pic_ms >= to {
                    continue;
                }
                let due = Duration::from_millis(pic_ms.saturating_sub(origin));
                if let ControlFlow::Break(interrupted) = wait_until_due(receiver, clock, due, size)
                {
                    return interrupted;
                }
                let next_due = next_unit_due_ms(units, pic_ms, origin);
                let late = clock.elapsed() > Duration::from_millis(next_due);
                if (!presented_any
                    || should_present_frame(late, last_presented.elapsed(), skipped))
                    && let Some(frame) = to_frame_play(&picture, *size, pic_ms.max(origin), serial)
                {
                    *shared.frame.lock().unwrap() = Some(frame);
                    last_presented = Instant::now();
                    skipped = 0;
                    presented_any = true;
                } else {
                    skipped = skipped.saturating_add(1);
                }
            }
        }
        index += 1;
    }

    // Drain any trailing buffered pictures so the end of range (or a single-keyframe range) still displays.
    for (pts, picture) in feeder.drain() {
        let pic_ms = pts_to_ms(pts);
        if pic_ms < origin || (pic_ms >= to && !(pic_ms == origin && !presented_any)) {
            continue;
        }
        let due = Duration::from_millis(pic_ms.saturating_sub(origin));
        if let ControlFlow::Break(interrupted) = wait_until_due(receiver, clock, due, size) {
            return interrupted;
        }
        let next_due = next_unit_due_ms(units, pic_ms, origin);
        let late = clock.elapsed() > Duration::from_millis(next_due);
        if (!presented_any || should_present_frame(late, last_presented.elapsed(), skipped))
            && let Some(frame) = to_frame_play(&picture, *size, pic_ms.max(origin), serial)
        {
            *shared.frame.lock().unwrap() = Some(frame);
            last_presented = Instant::now();
            skipped = 0;
            presented_any = true;
        } else {
            skipped = skipped.saturating_add(1);
        }
    }

    shared.ended.store(true, Ordering::Relaxed);
    None
}

/// Decodes a single H.264 keyframe access unit using the VOD decoder (supports `Profile::Main` CABAC and D3D11VA with
/// CPU fallback, draining if the transform holds the picture until EOS), falling back to openh264 when VOD fails.
pub(in crate::ui) fn decode_keyframe(first_unit: &[u8]) -> Option<Picture> {
    let from_vod = Decoder::new_vod().ok().and_then(|mut decoder| {
        decoder.set_vod_reorder(0);
        let mut frames = decoder.decode_vod(first_unit, 0).ok()?;
        if frames.is_empty() {
            frames = decoder.finish_vod().ok()?;
        }
        frames.into_iter().next().map(|(_, picture)| picture)
    });
    from_vod.or_else(|| {
        Decoder::software()
            .ok()
            .and_then(|mut decoder| decoder.decode(first_unit).ok().flatten())
    })
}

/// A still of the clip at `ms`, scaled to fit `fit`, as a JPEG data URL at quality 90 (module 956050: fit 640 x 360).
/// `None` when the picture cannot be decoded.
pub(super) fn still_data_url(units: &[Unit], ms: u64, fit: (u32, u32)) -> Option<String> {
    use base64::Engine as _;
    use image::{DynamicImage, RgbaImage, codecs::jpeg::JpegEncoder};
    let mut feeder = Feeder::new()?;
    let picture = feeder.picture_at(units, preview::unit_at(units, ms))?;
    let (width, height, rgba) = preview::scaled_rgba_area(&picture, fit.0, fit.1)?;
    let rgb = DynamicImage::ImageRgba8(RgbaImage::from_raw(width, height, rgba)?).to_rgb8();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&rgb)
        .ok()?;
    Some(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(jpeg)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_main_units(count: usize, keyframe_every: Option<usize>, step_ms: u64) -> Vec<Unit> {
        let mut generator = dc_media::synthetic::Generator::new(160, 96, 30, 800_000).unwrap();
        let mut units = Vec::with_capacity(count);
        for index in 0..count {
            let force_kf =
                index == 0 || keyframe_every.is_some_and(|every| index.is_multiple_of(every));
            let frame = generator
                .next(force_kf)
                .unwrap()
                .expect("synthetic frame emitted");
            if index == 0 {
                let sps = dc_media::h264::nals(&frame.data)
                    .find(|nal| nal[0] & 31 == dc_media::h264::NAL_SPS)
                    .expect("SPS in initial keyframe");
                assert_eq!(sps[1], 77, "expected H.264 Profile::Main");
            }
            units.push(Unit {
                data: frame.data,
                start_ms: index as u64 * step_ms,
                sync: frame.keyframe,
            });
        }
        units
    }

    #[test]
    fn feeder_seeks_across_gops_backward_and_drains_single_keyframe() {
        let units = encode_main_units(18, Some(6), 33);
        let mut feeder = Feeder::new().expect("VOD decoder");

        // Single-keyframe seek at index 0 drains cleanly and yields a picture.
        let p0 = feeder.picture_at(&units, 0).expect("first keyframe");
        assert_eq!((p0.width, p0.height), (160, 96));

        // Seek forward into GOP 2 (across GOP 1).
        let p15 = feeder.picture_at(&units, 15).expect("GOP 2 P-frame");
        assert_eq!((p15.width, p15.height), (160, 96));

        // Backward seek into GOP 1 flushes cleanly and decodes from keyframe 6.
        let p8 = feeder.picture_at(&units, 8).expect("GOP 1 P-frame");
        assert_eq!((p8.width, p8.height), (160, 96));

        // Forward seek inside same GOP and back to frame 0 both succeed.
        let p11 = feeder.picture_at(&units, 11).expect("same GOP forward");
        assert_eq!((p11.width, p11.height), (160, 96));
        let p0_again = feeder.picture_at(&units, 0).expect("back to frame 0");
        assert_eq!((p0_again.width, p0_again.height), (160, 96));

        // Corrupt access unit does not wedge the feeder permanently.
        let mut with_corrupt: Vec<Unit> = units
            .iter()
            .map(|u| Unit {
                data: u.data.clone(),
                start_ms: u.start_ms,
                sync: u.sync,
            })
            .collect();
        with_corrupt[7].data = vec![0, 0, 0, 1, 0x41, 0xff, 0x00, 0x11];
        let _ = feeder.picture_at(&with_corrupt, 7);
        let recovered = feeder
            .picture_at(&units, 12)
            .expect("recovers at next keyframe");
        assert_eq!((recovered.width, recovered.height), (160, 96));

        // Single-frame clip still_data_url drains and returns a valid JPEG data URL.
        let url = still_data_url(&units[..1], 0, (160, 96)).expect("still data URL");
        assert!(url.starts_with("data:image/jpeg;base64,"));
    }

    #[test]
    fn strip_sweeps_single_keyframe_clip_in_one_forward_pass_and_releases_decoder() {
        let units = encode_main_units(24, None, 33);
        assert_eq!(
            units.iter().filter(|u| u.sync).count(),
            1,
            "single-keyframe clip"
        );
        let (_tx, rx) = mpsc::channel();
        let shared = Shared::default();
        let mut strip = StripState::default();
        let times = vec![0, 132, 264, 396, 528, 693];
        strip.schedule(&units, times.clone(), 56);
        assert!(strip.feeder.is_none(), "decoder opens lazily");

        let mut total_fed = 0usize;
        while strip.has_work() {
            let (fed, cmd) = strip.step(&units, &rx, &shared);
            assert!(cmd.is_none());
            total_fed += fed;
        }
        // Highest target is unit 21 (`21 * 33 = 693 ms`), so a single pass feeds exactly 22 units (0..=21).
        assert_eq!(total_fed, 22);
        assert!(
            strip.feeder.is_none(),
            "idle strip releases its VOD decoder slot immediately"
        );
        let mut thumbs = std::mem::take(&mut *shared.thumbs.lock().unwrap());
        thumbs.sort_by_key(|thumb| thumb.slot);
        let slots: Vec<usize> = thumbs.iter().map(|thumb| thumb.slot).collect();
        assert_eq!(slots, vec![0, 1, 2, 3, 4, 5]);
        for thumb in thumbs {
            assert!(thumb.width > 0 && thumb.height > 0);
            assert_eq!(thumb.bgra.len(), (thumb.width * thumb.height * 4) as usize);
        }
    }

    #[test]
    fn strip_yields_cooperatively_when_command_arrives_mid_gop() {
        let units = encode_main_units(20, None, 33);
        let (tx, rx) = mpsc::channel();
        let shared = Shared::default();
        let mut strip = StripState::default();
        strip.schedule(&units, vec![19 * 33], 56);
        tx.send(Command::Seek { ms: 0, serial: 9 }).unwrap();

        let (fed, cmd) = strip.step(&units, &rx, &shared);
        assert_eq!(fed, STRIP_YIELD_EVERY);
        assert!(matches!(cmd, Some(Command::Seek { ms: 0, serial: 9 })));
        assert!(strip.has_work());

        // Resuming finishes the remaining units without re-decoding the first batch.
        let mut remaining_fed = 0usize;
        while strip.has_work() {
            let (fed, next_cmd) = strip.step(&units, &rx, &shared);
            assert!(next_cmd.is_none());
            remaining_fed += fed;
        }
        assert_eq!(fed + remaining_fed, 20);
        assert_eq!(shared.thumbs.lock().unwrap().len(), 1);
    }

    #[test]
    fn play_presents_overdue_frames_and_finds_catchup_keyframes() {
        // On-time frame always presents.
        assert!(should_present_frame(false, Duration::ZERO, 0));
        // Late frame skips briefly to recover pacing.
        assert!(!should_present_frame(true, Duration::from_millis(16), 0));
        assert!(!should_present_frame(true, Duration::from_millis(65), 3));
        // Overdue by wall-clock gap (>= 66 ms) or consecutive skip count (>= 4) MUST still present.
        assert!(should_present_frame(true, Duration::from_millis(66), 0));
        assert!(should_present_frame(true, Duration::from_millis(16), 4));

        // Catch-up picks the latest sync keyframe strictly after `index`, `<= clock_clip_ms`, and `< to_ms`.
        let unit = |start_ms, sync| Unit {
            data: Vec::new(),
            start_ms,
            sync,
        };
        let list = vec![
            unit(0, true),
            unit(100, false),
            unit(200, true),
            unit(300, false),
            unit(400, true),
            unit(500, true),
        ];
        assert_eq!(future_sync_keyframe(&list, 0, 600, 150), None);
        assert_eq!(future_sync_keyframe(&list, 0, 600, 200), Some(2));
        assert_eq!(future_sync_keyframe(&list, 0, 600, 450), Some(4));
        assert_eq!(future_sync_keyframe(&list, 0, 450, 550), Some(4));
        assert_eq!(future_sync_keyframe(&list, 4, 600, 450), None);
    }

    #[test]
    fn play_runs_single_keyframe_clip_after_drained_initial_seek() {
        let units = encode_main_units(6, None, 10);
        let mut feeder = Feeder::new().expect("VOD decoder");
        // Simulate initial paused seek that may drain EOS.
        assert!(feeder.picture_at(&units, 0).is_some());

        let (_tx, rx) = mpsc::channel();
        let shared = Shared::default();
        let mut size = (160, 96);
        let interrupted = play(&units, &mut feeder, &rx, &shared, &mut size, (0, 60), 7);
        assert!(interrupted.is_none());
        assert!(shared.ended.load(Ordering::Relaxed));
        let frame = shared
            .frame
            .lock()
            .unwrap()
            .take()
            .expect("playback emitted a frame");
        assert_eq!(frame.serial, 7);
        assert!(frame.ms > 0, "expected playback to advance past frame 0");
    }
}
