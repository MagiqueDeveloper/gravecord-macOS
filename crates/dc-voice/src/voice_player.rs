//! Playing voice messages: one engine for the whole app, one message at a time (the official player pauses the others
//! when one starts, `VOICE_MESSAGE_PLAYBACK_STARTED` in module 383055), with play and pause, seeking, the four speeds
//! of module 518950 and a volume.
//!
//! The official player is an `<audio>` element, so a speed change keeps the pitch (`preservesPitch` is on by default).
//! The same is done here with WSOLA: windows of 40 ms are taken from the source at the speed's pace, each slid up to
//! 10 ms to the place that continues the previous window best, and added together with Hann weights. At 1x the audio
//! is copied untouched.
//!
//! Voice messages supply decoded samples. For the clip editor, the worker expands only the Opus packets
//! currently playing and fills the same ring for the speaker. With the silent sink (capture runs, which must never
//! make a sound) the worker renders the same samples at the pace of the clock and drops them, so state and counts are
//! real.

use crate::{
    audio::output_config,
    ogg_opus,
    stream::{Decoder, Stream, Window},
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use dc_clips::preview_audio::{PreviewMix, PreviewTrack};
use std::sync::{
    Arc, Mutex, OnceLock, RwLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use tracing::{info, warn};

/// Samples per second of everything the engine renders.
const RATE: usize = 48_000;
/// Hann window length, hop and search range of the time stretch.
const WINDOW: usize = 1920;
const HOP: usize = WINDOW / 2;
const SEARCH: usize = 480;
/// How much rendered audio waits for the speaker: 100 ms.
const AHEAD: usize = RATE / 10;
/// How long a paused or finished player keeps its speaker stream open.
const IDLE_CLOSE: Duration = Duration::from_secs(5);
/// How often a playing message is rendered ahead and its position published.
const TICK: Duration = Duration::from_millis(5);

/// A decoded voice message, audio file or sound of a video at 48 kHz.
#[derive(Debug)]
pub struct Clip {
    sound: Sound,
    /// The samples of a clip that keeps growing while it plays ([`Clip::growing`]); `sound` is then empty.
    growing: Option<Arc<Growing>>,
    /// The samples around the playhead of a clip decoded while it plays ([`Clip::streamed`]); `sound` is then empty.
    streamed: Option<Stream>,
}

#[derive(Debug, Default)]
struct Growing {
    sound: RwLock<Sound>,
    complete: AtomicBool,
}

/// Samples as their mono mix, which waveforms and visualisers read as it is, and the side: half of what the left
/// channel has over the right one, so left is their sum and right their difference. The side is held in 16 bits, and
/// not at all while the channels are the same, as in a voice message or a one-channel recording in a stereo file.
#[derive(Debug, Default)]
pub(crate) struct Sound {
    mix: Vec<f32>,
    side: Vec<i16>,
}

const SIDE_SCALE: f32 = i16::MAX as f32;

fn side_bits(value: f32) -> i16 {
    (value * SIDE_SCALE).round() as i16
}

impl Sound {
    fn of(mix: Vec<f32>, side: impl Iterator<Item = f32>) -> Self {
        let mut side: Vec<i16> = side.map(side_bits).collect();
        if side.iter().all(|&value| value == 0) {
            side = Vec::new();
        }
        Self { mix, side }
    }

    pub(crate) fn extend(&mut self, mix: &[f32], side: &[f32]) {
        let start = self.mix.len();
        self.mix.extend_from_slice(mix);
        if self.side.is_empty() {
            if side.iter().all(|&value| side_bits(value) == 0) {
                return;
            }
            self.side.reserve(self.mix.capacity());
        }
        self.side.resize(start, 0);
        self.side.extend(side.iter().map(|&value| side_bits(value)));
    }

    pub(crate) fn len(&self) -> usize {
        self.mix.len()
    }

    /// Makes room for `samples` in all.
    pub(crate) fn reserve_to(&mut self, samples: usize) {
        self.mix
            .reserve_exact(samples.saturating_sub(self.mix.len()));
    }

    pub(crate) fn extend_silence(&mut self, samples: usize) {
        self.mix.resize(self.mix.len() + samples, 0.);
    }

    /// Lets go of the first `samples`; returns how many there were.
    pub(crate) fn drop_front(&mut self, samples: usize) -> usize {
        let samples = samples.min(self.mix.len());
        self.mix.drain(..samples);
        self.side.drain(..samples.min(self.side.len()));
        samples
    }

    pub(crate) fn clear(&mut self) {
        self.mix.clear();
        self.side.clear();
    }
}

/// The decoding side of a [`Clip::growing`] clip: it appends samples, and marks the clip complete when it is done or
/// dropped.
#[derive(Debug)]
pub struct ClipWriter(Arc<Growing>);

impl ClipWriter {
    pub fn push(&self, samples: &[f32]) {
        self.push_stereo(samples, &[]);
    }

    /// The mono mix of the next samples and their side, as [`crate::sound::decode_stream`] gives them.
    pub fn push_stereo(&self, samples: &[f32], side: &[f32]) {
        if let Ok(mut held) = self.0.sound.write() {
            held.extend(samples, side);
        }
    }

    /// The samples written so far.
    pub fn len(&self) -> usize {
        self.0.sound.read().map_or(0, |held| held.mix.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// No more samples come: the clip ends where it is.
    pub fn finish(&self) {
        self.0.complete.store(true, Ordering::Release);
    }
}

impl Drop for ClipWriter {
    fn drop(&mut self) {
        self.finish();
    }
}

impl Clip {
    /// Decodes an Ogg Opus file.
    pub fn from_ogg(bytes: &[u8]) -> Result<Self, &'static str> {
        let pcm = ogg_opus::decode(bytes)?;
        Ok(Self::whole(Sound::of(pcm.samples, pcm.side.into_iter())))
    }

    /// The file of a voice message attachment. It is Ogg Opus when the sender's client recorded it, but some clients
    /// send other audio under `voice-message.ogg` (an uploaded mp3, a WebM recording); the official player is an
    /// `<audio>` element that plays whatever the bytes are, so anything [`Self::from_file`] reads is played too.
    pub fn from_voice_message(bytes: Vec<u8>) -> Result<Self, &'static str> {
        match Self::from_ogg(&bytes) {
            Ok(clip) => Ok(clip),
            Err(ogg) => Self::from_file(bytes).map_err(|_| ogg),
        }
    }

    /// Any audio file (mp3, ogg, wav, flac, m4a): decoded whole, at 48 kHz.
    pub fn from_file(bytes: Vec<u8>) -> Result<Self, &'static str> {
        crate::sound::decode_attachment(bytes).map(|sound| Self::from_decoded(&sound))
    }

    fn from_decoded(sound: &crate::sound::Decoded) -> Self {
        let mix = crate::sound::render(sound, RATE as u32, 1, 1.0);
        let side = crate::sound::render_side(sound, RATE as u32);
        Self::whole(Sound::of(mix, side))
    }

    /// Zero-copy variant of [`Self::from_file`] for an already-shared attachment buffer.
    pub fn from_shared_file<B>(bytes: B) -> Result<Self, &'static str>
    where
        B: AsRef<[u8]> + Send + Sync + 'static,
    {
        crate::sound::decode_attachment_shared(bytes).map(|sound| Self::from_decoded(&sound))
    }

    /// Mono samples at 48 kHz.
    pub fn from_samples(samples: Vec<f32>) -> Self {
        Self::whole(Sound {
            mix: samples,
            side: Vec::new(),
        })
    }

    /// Interleaved stereo samples at 48 kHz.
    pub fn from_stereo(samples: &[f32]) -> Self {
        let pairs = samples.as_chunks::<2>().0;
        Self::whole(Sound::of(
            pairs.iter().map(|pair| (pair[0] + pair[1]) * 0.5).collect(),
            pairs.iter().map(|pair| (pair[0] - pair[1]) * 0.5),
        ))
    }

    fn whole(sound: Sound) -> Self {
        Self {
            sound,
            growing: None,
            streamed: None,
        }
    }

    /// A clip decoded while it plays, from a file that may still be arriving. It holds a few seconds around the
    /// playhead, however long the sound is.
    pub fn streamed(decoder: Decoder) -> Self {
        Self {
            sound: Sound::default(),
            growing: None,
            streamed: Some(Stream::new(decoder)),
        }
    }

    /// A clip whose samples arrive while it plays (a video's sound decoded as its file downloads), with room for
    /// `capacity` samples. Playing past the samples in waits for more instead of ending, until the writer finishes.
    pub fn growing(capacity: usize) -> (Self, ClipWriter) {
        let growing = Arc::new(Growing {
            sound: RwLock::new(Sound {
                mix: Vec::with_capacity(capacity),
                side: Vec::new(),
            }),
            complete: AtomicBool::new(false),
        });
        let clip = Self {
            sound: Sound::default(),
            growing: Some(Arc::clone(&growing)),
            streamed: None,
        };
        (clip, ClipWriter(growing))
    }

    pub fn seconds(&self) -> f64 {
        self.len() as f64 / RATE as f64
    }

    /// The samples of the whole sound, for a [`Clip::streamed`] clip as its file tells them until the end is decoded.
    pub fn len(&self) -> usize {
        match (&self.growing, &self.streamed) {
            (Some(growing), _) => growing.sound.read().map_or(0, |held| held.mix.len()),
            (_, Some(stream)) => stream.len(),
            _ => self.sound.mix.len(),
        }
    }

    /// The mono mix of the decoded samples, at 48 kHz. Empty for a [`Clip::growing`] or [`Clip::streamed`] clip.
    pub fn samples(&self) -> &[f32] {
        &self.sound.mix
    }

    /// Runs `read` on the samples in so far.
    fn with_sound<T>(&self, read: impl FnOnce(&Sound) -> T) -> T {
        match &self.growing {
            Some(growing) => match growing.sound.read() {
                Ok(held) => read(&held),
                Err(_) => read(&Sound::default()),
            },
            None => read(&self.sound),
        }
    }

    /// Runs `read` on the mono mix held around the playhead and the place in the sound of its first sample: the whole
    /// sound but for a [`Clip::streamed`] clip.
    pub fn with_mix<T>(&self, read: impl FnOnce(usize, &[f32]) -> T) -> Option<T> {
        match &self.streamed {
            Some(stream) => stream.look(|window| read(window.start, &window.sound.mix)),
            None => Some(self.with_sound(|sound| read(0, &sound.mix))),
        }
    }

    /// The length is known: no more samples will come, or for a [`Clip::streamed`] clip its file tells how many.
    pub fn is_complete(&self) -> bool {
        if let Some(stream) = &self.streamed {
            return stream.len_known();
        }
        self.growing
            .as_ref()
            .is_none_or(|growing| growing.complete.load(Ordering::Acquire))
    }

    /// Whether playing from `seconds` has the next `ahead` seconds decoded, or as many as are left. A
    /// [`Clip::streamed`] clip decodes from there next when it has not.
    pub fn ready(&self, seconds: f64, ahead: f64) -> bool {
        let samples = |seconds: f64| (seconds.max(0.) * RATE as f64) as usize;
        match &self.streamed {
            Some(stream) => stream.ready(samples(seconds), samples(ahead)),
            None => self.is_complete() || self.len() >= samples(seconds + ahead),
        }
    }

    /// Whether the clip decodes while it plays.
    pub fn is_streamed(&self) -> bool {
        self.streamed.is_some()
    }

    /// Why a [`Clip::streamed`] clip cannot go on; the next play tries again.
    pub fn failure(&self) -> Option<String> {
        self.streamed.as_ref().and_then(Stream::failure)
    }

    /// Gives `each` the mix and the side of this clip and of `other` at every place of `from..to`.
    #[cfg(test)]
    pub(crate) fn compare(
        &self,
        other: &Self,
        from: usize,
        to: usize,
        mut each: impl FnMut((f32, f32), (f32, f32)),
    ) {
        let read = |source: &dyn Samples, at: usize| (source.at(at), source.side(at));
        other.with_sound(|other| {
            self.streamed.as_ref().expect("a streamed clip").look(|window| {
                assert!(window.start <= from && window.count() >= to, "not held");
                (from..to).for_each(|at| each(read(window, at), read(other, at)));
            })
        });
    }

    fn retry(&self) {
        if let Some(stream) = &self.streamed {
            stream.retry();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// What the engine is doing, as the player reads it each frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// The message that is loaded (the one asked to play last).
    pub key: Option<String>,
    pub playing: bool,
    /// Played to its end; cleared by the next play or seek.
    pub ended: bool,
    /// Seconds into the message that are being heard now: what was rendered, less what waits in the ring and in the
    /// device (as an `<audio>` element's `currentTime`). It does not go back before the point a play or seek started
    /// from while that point's audio is still on its way out.
    pub position: f64,
    /// The speaker's output latency in seconds (from the speaker's callback until its newest sample is heard), 0 when
    /// silent or not yet known.
    pub output_latency: f64,
    /// Samples rendered since the message was started, at 48 kHz after the speed change.
    pub rendered: u64,
    /// Why it could not play.
    pub error: Option<String>,
    /// The number of the last [`Engine::play`] applied: a player compares it with the number its own play returned to
    /// know whether this status already answers that play.
    pub play_seq: u64,
}

/// A message may grow while playing. The editor supplies complete tracks
/// and mixes just the current hop instead of keeping another 48 kHz copy.
enum Playback {
    Single(Arc<Clip>),
    Mixed(Box<Mix>),
}

impl Playback {
    fn len(&self) -> usize {
        match self {
            Self::Single(clip) => clip.len(),
            Self::Mixed(mix) => mix.len,
        }
    }

    fn seconds(&self) -> f64 {
        self.len() as f64 / RATE as f64
    }

    fn is_complete(&self) -> bool {
        match self {
            Self::Single(clip) => clip.is_complete(),
            Self::Mixed(_) => true,
        }
    }
}

// Each playback owns its cursor. The worker reads through Samples, which
// takes &self, but the decoder advances. No locks or sharing on the audio path.
struct Mix {
    len: usize,
    stereo: bool,
    reader: std::cell::RefCell<MixReader>,
}

struct MixReader {
    audio: PreviewMix,
    // Only needed when time stretching probes nearby samples out of order.
    start: usize,
    window: Vec<f32>,
    side: Vec<f32>,
}

impl Mix {
    fn playback(tracks: Vec<Arc<PreviewTrack>>) -> Playback {
        let audio = PreviewMix::new(tracks);
        Playback::Mixed(Box::new(Self {
            len: audio.len(),
            stereo: audio.is_stereo(),
            reader: std::cell::RefCell::new(MixReader {
                audio,
                start: 0,
                window: Vec::new(),
                side: Vec::new(),
            }),
        }))
    }
}

enum Command {
    Play {
        key: String,
        clip: Playback,
        from: f64,
        seq: u64,
    },
    Pause,
    Seek(f64),
    Speed(f32),
    Volume(f32),
    Muted(bool),
    Stop(Option<String>),
}

pub struct Engine {
    commands: mpsc::Sender<Command>,
    status: Arc<Mutex<Status>>,
    plays: AtomicU64,
}

static SILENT: AtomicBool = AtomicBool::new(false);

/// Capture runs and tests never open the speaker; set before the first use of [`engine`].
pub fn set_silent(silent: bool) {
    SILENT.store(silent, Ordering::Release);
}

/// The one engine of the app, started on first use.
pub fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| Engine::start(SILENT.load(Ordering::Acquire)))
}

impl Engine {
    /// Starts a worker. `silent` renders without a speaker.
    pub fn start(silent: bool) -> Self {
        let (commands, receive) = mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let shared = status.clone();
        let _ = std::thread::Builder::new()
            .name("dc-voice-message".into())
            .spawn(move || Worker::new(silent, shared).run(&receive));
        Self {
            commands,
            status,
            plays: AtomicU64::new(0),
        }
    }

    /// An engine that reports `status` and never applies a command, for tests of players that must not trust the
    /// status before the engine has caught up with their last command. The returned handle sets what it reports.
    #[doc(hidden)]
    pub fn stalled(status: Status) -> (Self, Arc<Mutex<Status>>) {
        let (commands, receive) = mpsc::channel();
        // Commands are kept, unread, for as long as the engine lives.
        std::mem::forget(receive);
        let status = Arc::new(Mutex::new(status));
        (
            Self {
                commands,
                status: status.clone(),
                plays: AtomicU64::new(0),
            },
            status,
        )
    }

    /// Starts `clip` (the message `key`) at `from` seconds; whatever played before stops. Returns the number this play
    /// will carry in [`Status::play_seq`] once applied.
    pub fn play(&self, key: &str, clip: Arc<Clip>, from: f64) -> u64 {
        self.play_source(key, Playback::Single(clip), from)
    }

    /// Play complete tracks of an edited clip in sync. Growing voice
    /// messages have no fixed samples and use `play` instead.
    pub fn play_tracks(&self, key: &str, mut tracks: Vec<Arc<PreviewTrack>>, from: f64) {
        tracks.retain(|clip| !clip.is_empty());
        if tracks.is_empty() {
            self.stop_if_current(key.to_owned());
        } else {
            self.play_source(key, Mix::playback(tracks), from);
        }
    }

    fn play_source(&self, key: &str, clip: Playback, from: f64) -> u64 {
        let seq = self.plays.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.commands.send(Command::Play {
            key: key.to_owned(),
            clip,
            from,
            seq,
        });
        seq
    }

    pub fn pause(&self) {
        let _ = self.commands.send(Command::Pause);
    }

    /// Resumes the loaded message, or restarts it when it has ended.
    pub fn seek(&self, seconds: f64) {
        let _ = self.commands.send(Command::Seek(seconds));
    }

    /// One of [`crate::voice_wave::SPEEDS`].
    pub fn set_speed(&self, speed: f32) {
        let _ = self.commands.send(Command::Speed(speed));
    }

    /// 0 to 1, the player's volume slider.
    pub fn set_volume(&self, volume: f32) {
        let _ = self.commands.send(Command::Volume(volume));
    }

    pub fn set_muted(&self, muted: bool) {
        let _ = self.commands.send(Command::Muted(muted));
    }

    /// Unloads the message.
    pub fn stop(&self) {
        let _ = self.commands.send(Command::Stop(None));
    }

    /// Drop a closed editor's audio even if its play command is still queued.
    /// Checking the key on the worker keeps newer playback untouched.
    pub fn stop_if_current(&self, key: String) {
        let _ = self.commands.send(Command::Stop(Some(key)));
    }

    pub fn status(&self) -> Status {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default()
    }
}

/// The time stretcher: reads a source at `speed` times real time and hands out the audio at its own pitch.
#[derive(Debug, Default)]
struct Stretch {
    /// Where the next window nominally starts, in source samples.
    position: f64,
    /// The falling half of the last window, to be added to the next hop.
    tail: Vec<f32>,
    /// The side of the hop handed out last ([`Sound`]) and of `tail`; empty for a source of one channel.
    side: Vec<f32>,
    side_tail: Vec<f32>,
    /// Where the last window started.
    last: Option<usize>,
}

fn hann() -> &'static [f32] {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    TABLE.get_or_init(|| {
        (0..WINDOW)
            .map(|index| 0.5 - 0.5 * (std::f32::consts::TAU * index as f32 / WINDOW as f32).cos())
            .collect()
    })
}

trait Samples {
    fn count(&self) -> usize;
    fn at(&self, index: usize) -> f32;

    /// Whether [`Self::side`] is ever anything but 0.
    fn is_stereo(&self) -> bool {
        false
    }

    fn side(&self, _index: usize) -> f32 {
        0.
    }

    /// The hop from `start`, its side in `side` when there is one.
    fn hop(&self, start: usize, side: &mut Vec<f32>) -> Vec<f32> {
        if self.is_stereo() {
            side.extend((0..HOP).map(|i| self.side(start + i)));
        }
        (0..HOP).map(|i| self.at(start + i)).collect()
    }
}

impl Samples for [f32] {
    fn count(&self) -> usize {
        self.len()
    }

    fn at(&self, index: usize) -> f32 {
        self.get(index).copied().unwrap_or(0.)
    }
}

impl Samples for Sound {
    fn count(&self) -> usize {
        self.mix.len()
    }

    fn at(&self, index: usize) -> f32 {
        self.mix.get(index).copied().unwrap_or(0.)
    }

    fn is_stereo(&self) -> bool {
        !self.side.is_empty()
    }

    fn side(&self, index: usize) -> f32 {
        self.side
            .get(index)
            .map_or(0., |&value| f32::from(value) / SIDE_SCALE)
    }
}

impl Samples for Window {
    fn count(&self) -> usize {
        self.start + self.sound.len()
    }

    fn at(&self, index: usize) -> f32 {
        index
            .checked_sub(self.start)
            .map_or(0., |index| self.sound.at(index))
    }

    fn is_stereo(&self) -> bool {
        self.sound.is_stereo()
    }

    fn side(&self, index: usize) -> f32 {
        index
            .checked_sub(self.start)
            .map_or(0., |index| self.sound.side(index))
    }
}

impl Mix {
    /// The mix and the side at `index`.
    fn pair(&self, index: usize) -> (f32, f32) {
        if index >= self.len {
            return (0., 0.);
        }
        let mut reader = self.reader.borrow_mut();
        let MixReader {
            audio,
            start,
            window,
            side,
        } = &mut *reader;
        if index < *start || index - *start >= window.len() {
            // A stretch search probes the same samples many times.
            // Keep overlap when sliding forward so Opus doesn't have
            // to seek backwards to the previous checkpoint each hop.
            let next = index.saturating_sub(HOP);
            let overlap = next
                .checked_sub(*start)
                .filter(|&skip| skip < window.len())
                .map(|skip| {
                    window.copy_within(skip.., 0);
                    side.copy_within(skip.., 0);
                    window.len() - skip
                })
                .unwrap_or(0);
            *start = next;
            window.resize(WINDOW + SEARCH * 2 + HOP, 0.);
            side.resize(window.len(), 0.);
            audio.read_stereo(next + overlap, &mut window[overlap..], &mut side[overlap..]);
        }
        let at = index - *start;
        (window[at].clamp(-1., 1.), side[at])
    }
}

impl Samples for Mix {
    fn count(&self) -> usize {
        self.len
    }

    fn at(&self, index: usize) -> f32 {
        self.pair(index).0
    }

    fn is_stereo(&self) -> bool {
        self.stereo
    }

    fn side(&self, index: usize) -> f32 {
        self.pair(index).1
    }

    fn hop(&self, start: usize, side: &mut Vec<f32>) -> Vec<f32> {
        let mut out = vec![0f32; HOP];
        side.resize(HOP, 0.);
        self.reader
            .borrow_mut()
            .audio
            .read_stereo(start, &mut out, side);
        for value in &mut out {
            *value = value.clamp(-1., 1.);
        }
        out
    }
}

impl Stretch {
    fn seek(&mut self, sample: usize) {
        self.position = sample as f64;
        self.tail.clear();
        self.last = None;
    }

    fn finished(&self, source: &(impl Samples + ?Sized)) -> bool {
        self.position >= source.count() as f64
    }

    /// The next 20 ms of output; its side is in `self.side`.
    fn next(&mut self, source: &(impl Samples + ?Sized), speed: f32) -> Vec<f32> {
        self.side.clear();
        if (speed - 1.).abs() < 1e-3 {
            let start = self.position as usize;
            self.tail.clear();
            self.last = None;
            self.position += HOP as f64;
            return source.hop(start, &mut self.side);
        }
        let nominal = self.position as usize;
        let start = match self.last {
            Some(previous) if !self.tail.is_empty() => {
                // The segment that would have followed the last window if the source had played on.
                let natural: Vec<f32> = (0..HOP)
                    .map(|index| source.at(previous + HOP + index))
                    .collect();
                let low = nominal.saturating_sub(SEARCH);
                let high = nominal + SEARCH;
                let (mut best, mut best_score) = (nominal, f32::MIN);
                let mut candidate = low;
                while candidate <= high {
                    let (mut dot, mut energy) = (0f32, 1e-6f32);
                    let mut index = 0;
                    while index < HOP {
                        let sample = source.at(candidate + index);
                        dot += sample * natural[index];
                        energy += sample * sample;
                        index += 4;
                    }
                    let score = dot / energy.sqrt();
                    if score > best_score {
                        best_score = score;
                        best = candidate;
                    }
                    candidate += 2;
                }
                best
            }
            _ => nominal,
        };
        let window = hann();
        let first = self.tail.is_empty();
        if source.is_stereo() {
            // Both channels take the same windows, so they stay in step with each other.
            let tail = &self.side_tail;
            self.side.extend((0..HOP).map(|index| {
                let side = source.side(start + index);
                if first {
                    side
                } else {
                    tail.get(index).copied().unwrap_or(0.) + side * window[index]
                }
            }));
            self.side_tail = (0..HOP)
                .map(|index| source.side(start + HOP + index) * window[HOP + index])
                .collect();
        }
        let mut out: Vec<f32> = Vec::with_capacity(HOP);
        if first {
            // The first window after a start or a seek: its rising half is played as it is.
            out.extend((0..HOP).map(|index| source.at(start + index)));
        } else {
            out.extend(
                (0..HOP).map(|index| self.tail[index] + source.at(start + index) * window[index]),
            );
        }
        self.tail = (0..HOP)
            .map(|index| source.at(start + HOP + index) * window[HOP + index])
            .collect();
        self.last = Some(start);
        self.position += HOP as f64 * f64::from(speed);
        out
    }
}

struct Worker {
    silent: bool,
    status: Arc<Mutex<Status>>,
    /// The number of the last play applied.
    play_seq: u64,
    key: Option<String>,
    clip: Option<Playback>,
    stretch: Stretch,
    playing: bool,
    ended: bool,
    speed: f32,
    volume: f32,
    muted: bool,
    rendered: u64,
    sink: Option<Sink>,
    /// The silent sink's clock.
    paced_at: Instant,
    owed: f64,
    error: Option<String>,
    /// Where the last play or seek started, in seconds.
    start: f64,
    /// Since when nothing has played, to let the speaker go after [`IDLE_CLOSE`].
    idle_since: Option<Instant>,
}

/// What the speaker's callback and the worker share.
#[derive(Default)]
struct Shared {
    /// Samples pushed before the last flush: the callback drops what it has not played of them.
    discard_until: AtomicU64,
    /// Samples the callback has taken from the ring, played or dropped.
    taken: AtomicU64,
    /// When the callback last ran (nanoseconds since the sink opened), and how long from then until the newest sample
    /// it took is heard: the device's own delay (`playback - callback`) and the buffer it filled.
    callback_at: AtomicU64,
    heard_in: AtomicU64,
    /// The stream reported an error (the device went away): open a new one.
    failed: AtomicBool,
}

/// The speaker: a ring the callback reads. It stays open across pauses and seeks, as an `<audio>` element's output
/// does; a flush only tells the callback to drop what was queued.
struct Sink {
    _stream: cpal::Stream,
    /// The left and the right sample of each frame.
    ring: rtrb::Producer<[f32; 2]>,
    /// Frames pushed since the sink opened.
    pushed: u64,
    shared: Arc<Shared>,
    opened: Instant,
    /// The device it plays on, to follow a change of the system default between plays.
    device: Option<String>,
}

impl Sink {
    fn push(&mut self, frame: [f32; 2]) {
        if self.ring.push(frame).is_ok() {
            self.pushed += 1;
        }
    }

    /// Drops everything queued: the callback skips to what is pushed next, fading out what was sounding.
    fn flush(&mut self) {
        self.shared
            .discard_until
            .store(self.pushed, Ordering::Release);
    }

    /// Samples queued that will still be played.
    fn pending(&self) -> usize {
        let from = self
            .shared
            .taken
            .load(Ordering::Acquire)
            .max(self.shared.discard_until.load(Ordering::Acquire));
        self.pushed.saturating_sub(from) as usize
    }

    /// The device's output latency: from a callback until the newest sample it took is heard.
    fn latency(&self) -> f64 {
        self.shared.heard_in.load(Ordering::Acquire) as f64 / 1e9
    }

    /// Seconds until what the callback has taken so far is heard, now.
    fn unheard(&self) -> f64 {
        unheard_at(
            self.shared.heard_in.load(Ordering::Acquire),
            self.shared.callback_at.load(Ordering::Acquire),
            self.opened.elapsed().as_nanos() as u64,
        )
    }
}

/// Seconds until the newest sample a callback took is heard, `now` (nanoseconds, as `callback_at`): it was `heard_in`
/// away at the callback, and time has passed since.
fn unheard_at(heard_in: u64, callback_at: u64, now: u64) -> f64 {
    heard_in.saturating_sub(now.saturating_sub(callback_at)) as f64 / 1e9
}

impl Worker {
    fn new(silent: bool, status: Arc<Mutex<Status>>) -> Self {
        Self {
            silent,
            status,
            play_seq: 0,
            key: None,
            clip: None,
            stretch: Stretch::default(),
            playing: false,
            ended: false,
            speed: 1.,
            volume: 1.,
            muted: false,
            rendered: 0,
            sink: None,
            paced_at: Instant::now(),
            owed: 0.,
            error: None,
            start: 0.,
            idle_since: None,
        }
    }

    fn run(&mut self, receive: &mpsc::Receiver<Command>) {
        loop {
            let received = match self.wake_in(Instant::now()) {
                Some(wait) => receive.recv_timeout(wait),
                // Nothing plays and the speaker is let go: nothing changes until a command comes.
                None => receive
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
            match received {
                Ok(command) => {
                    self.apply(command);
                    // Commands that arrive together are all read before anything is rendered.
                    while let Ok(command) = receive.try_recv() {
                        self.apply(command);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            self.render();
            self.publish();
        }
    }

    /// How long the worker may wait for a command before it must render again: [`TICK`] while a message plays, the
    /// time left until the open speaker is let go while it is paused or ended, and no limit once it is let go.
    fn wake_in(&self, now: Instant) -> Option<Duration> {
        if self.playing {
            return Some(TICK);
        }
        self.sink.as_ref()?;
        Some(match self.idle_since {
            Some(since) => (since + IDLE_CLOSE).saturating_duration_since(now),
            // Not idle yet as far as `render` knows: it starts the count on the next pass.
            None => Duration::ZERO,
        })
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Play {
                key,
                clip,
                from,
                seq,
            } => {
                self.play_seq = seq;
                if let Playback::Single(clip) = &clip {
                    clip.retry();
                }
                let same = self.key.as_deref() == Some(key.as_str());
                if !same || self.clip.is_none() {
                    self.rendered = 0;
                }
                info!(
                    samples = clip.len(),
                    seconds = clip.seconds(),
                    from,
                    speed = self.speed,
                    silent = self.silent,
                    "voice message play"
                );
                // A play from the end starts over; a clip still growing waits there for its samples.
                let start = if from >= clip.seconds() && clip.is_complete() {
                    0.
                } else {
                    from.max(0.)
                };
                // A play from silence follows a change of the system's default speaker; a play over a playing
                // message stays on the open stream.
                if !self.playing
                    && self
                        .sink
                        .as_ref()
                        .is_some_and(|sink| sink.device != default_device())
                {
                    self.sink = None;
                }
                self.stretch.seek((start * RATE as f64) as usize);
                self.start = start;
                self.key = Some(key);
                self.clip = Some(clip);
                self.ended = false;
                self.error = None;
                self.playing = true;
                self.paced_at = Instant::now();
                self.owed = 0.;
                self.flush();
            }
            Command::Pause => {
                if self.playing {
                    info!(rendered = self.rendered, "voice message paused");
                    // What was rendered but not heard is dropped: resume from what was heard.
                    let heard = self.heard_position();
                    self.stretch.seek((heard * RATE as f64) as usize);
                    self.start = heard;
                }
                self.playing = false;
                self.flush();
            }
            Command::Seek(seconds) => {
                if let Some(clip) = &self.clip {
                    let seconds = if clip.is_complete() {
                        seconds.clamp(0., clip.seconds())
                    } else {
                        seconds.max(0.)
                    };
                    self.stretch.seek((seconds * RATE as f64) as usize);
                    self.start = seconds;
                    self.ended = false;
                    self.flush();
                }
            }
            Command::Speed(speed) => {
                self.speed = speed.clamp(0.25, 3.5);
                self.stretch.tail.clear();
                self.stretch.last = None;
            }
            Command::Volume(volume) => self.volume = volume.clamp(0., 1.),
            Command::Muted(muted) => self.muted = muted,
            Command::Stop(owner) => {
                if owner.is_some() && owner != self.key {
                    return;
                }
                self.playing = false;
                self.clip = None;
                self.key = None;
                self.ended = false;
                // Nothing is loaded: the speaker is let go.
                self.sink = None;
            }
        }
    }

    /// Drops what is waiting for the speaker (after a seek or a pause). The stream stays open.
    fn flush(&mut self) {
        if let Some(sink) = &mut self.sink {
            sink.flush();
        }
    }

    fn pending(&self) -> usize {
        self.sink.as_ref().map_or(0, Sink::pending)
    }

    /// Seconds into the message being heard now: rendered, less what waits in the ring and in the device.
    fn heard_position(&self) -> f64 {
        let Some(clip) = &self.clip else {
            return 0.;
        };
        // A seek into a growing clip can precede its samples. Clamping
        // back to the downloaded prefix also moves a later pause there.
        let available = clip.seconds();
        if self.start > available && !clip.is_complete() {
            return self.start;
        }
        heard_seconds(
            self.stretch.position,
            self.pending(),
            self.sink.as_ref().map_or(0., Sink::unheard),
            self.speed,
            self.start,
            available,
        )
    }

    fn render(&mut self) {
        if !self.playing {
            self.paced_at = Instant::now();
            // Paused or ended a while: the speaker is let go (a resume soon after keeps the open stream).
            let idle = *self.idle_since.get_or_insert_with(Instant::now);
            if self.sink.is_some() && idle.elapsed() >= IDLE_CLOSE {
                self.sink = None;
            }
            return;
        }
        self.idle_since = None;
        let Some(clip) = self.clip.take() else {
            return;
        };
        match &clip {
            Playback::Single(clip) => {
                if let Some(stream) = &clip.streamed {
                    let place = self.stretch.position as usize;
                    stream.read(place, |window, last| self.render_from(window, last));
                    if self.ended
                        && let Some(reason) = stream.failure()
                    {
                        warn!("voice message stopped: {reason}");
                        self.ended = false;
                        self.error = Some(reason);
                    }
                } else {
                    let complete = clip.is_complete();
                    clip.with_sound(|source| self.render_from(source, complete));
                }
            }
            Playback::Mixed(mix) => self.render_from(mix.as_ref(), true),
        }
        self.clip = Some(clip);
    }

    /// Whether the stretch can render its next hop from `source`: anything left of a complete clip, and of a growing
    /// one only a full window past the next hop, so it never plays the silence past what has been decoded.
    fn can_render(&self, source: &(impl Samples + ?Sized), complete: bool) -> bool {
        if complete {
            !self.stretch.finished(source)
        } else {
            self.stretch.position + (WINDOW + SEARCH + HOP) as f64 <= source.count() as f64
        }
    }

    fn render_from(&mut self, source: &(impl Samples + ?Sized), complete: bool) {
        if self.silent {
            self.owed += self.paced_at.elapsed().as_secs_f64() * RATE as f64;
            self.paced_at = Instant::now();
            while self.owed >= HOP as f64 && self.can_render(source, complete) {
                let hop = self.stretch.next(source, self.speed);
                self.rendered += hop.len() as u64;
                self.owed -= HOP as f64;
            }
            if !self.can_render(source, complete) {
                // Waiting for samples: the wait is not owed afterwards.
                self.owed = self.owed.min(HOP as f64);
            }
        } else {
            if self
                .sink
                .as_ref()
                .is_some_and(|sink| sink.shared.failed.load(Ordering::Acquire))
            {
                warn!("voice message speaker stream failed; reopening");
                self.sink = None;
            }
            if self.sink.is_none() {
                match open_sink() {
                    Ok(sink) => self.sink = Some(sink),
                    Err(error) => {
                        warn!("voice message not played: {error}");
                        self.error = Some(error.to_owned());
                        self.playing = false;
                        return;
                    }
                }
            }
            let gain = if self.muted { 0. } else { self.volume };
            while self.pending() < AHEAD && self.can_render(source, complete) {
                let hop = self.stretch.next(source, self.speed);
                self.rendered += hop.len() as u64;
                if let Some(sink) = &mut self.sink {
                    for (index, mix) in hop.into_iter().enumerate() {
                        let side = self.stretch.side.get(index).copied().unwrap_or(0.);
                        sink.push([mix + side, mix - side].map(|s| (s * gain).clamp(-1., 1.)));
                    }
                }
            }
        }
        if complete && self.stretch.finished(source) && (self.silent || self.pending() == 0) {
            info!(rendered = self.rendered, "voice message ended");
            self.playing = false;
            self.ended = true;
            self.flush();
        }
    }

    fn publish(&self) {
        let position = match &self.clip {
            Some(clip) if self.ended => clip.seconds(),
            Some(_) => self.heard_position(),
            None => 0.,
        };
        let output_latency = self.sink.as_ref().map_or(0., Sink::latency);
        if let Ok(mut status) = self.status.lock() {
            *status = Status {
                key: self.key.clone(),
                playing: self.playing,
                ended: self.ended,
                position,
                output_latency,
                rendered: self.rendered,
                error: self.error.clone(),
                play_seq: self.play_seq,
            };
        }
    }
}

/// Opens the system's default speaker. The volume of a voice message is the player's own slider, not the output
/// volume of Voice & Video.
fn open_sink() -> Result<Sink, &'static str> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or("No speaker is available")?;
    let config = output_config(&device)?;
    let channels = usize::from(config.channels()).max(1);
    let device_rate = f64::from(config.sample_rate());
    let (producer, consumer) = rtrb::RingBuffer::<[f32; 2]>::new(RATE);
    let shared = Arc::new(Shared::default());
    let opened = Instant::now();
    let mut feed = Feed::new(consumer, shared.clone(), RATE as f64 / device_rate);
    let stream_config = crate::audio::pulse_buffer(&host, config.config());
    let timing = shared.clone();
    let mut fill = move |data: &mut [f32], info: &cpal::OutputCallbackInfo| {
        feed.fill(data, channels);
        // The device's delay until this buffer starts sounding, and the buffer itself.
        let stamp = info.timestamp();
        let delay = stamp.playback.duration_since(stamp.callback)
            + Duration::from_secs_f64((data.len() / channels) as f64 / device_rate);
        timing
            .heard_in
            .store(delay.as_nanos() as u64, Ordering::Release);
        timing
            .callback_at
            .store(opened.elapsed().as_nanos() as u64, Ordering::Release);
    };
    let failed = shared.clone();
    let on_error = move |error: cpal::Error| {
        warn!("voice message speaker stream error: {error}");
        failed.failed.store(true, Ordering::Release);
    };
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => device.build_output_stream(
            stream_config,
            move |data: &mut [f32], info| fill(data, info),
            on_error,
            None,
        ),
        cpal::SampleFormat::I16 => {
            let mut scratch: Vec<f32> = Vec::new();
            device.build_output_stream(
                stream_config,
                move |data: &mut [i16], info| {
                    scratch.resize(data.len(), 0.);
                    fill(&mut scratch, info);
                    for (slot, value) in data.iter_mut().zip(&scratch) {
                        *slot = (value.clamp(-1., 1.) * f32::from(i16::MAX)) as i16;
                    }
                },
                on_error,
                None,
            )
        }
        _ => return Err("Speaker sample format is not supported"),
    }
    .map_err(|_| "Could not open speaker device")?;
    stream
        .play()
        .map_err(|_| "Could not start speaker playback")?;
    Ok(Sink {
        _stream: stream,
        ring: producer,
        pushed: 0,
        shared,
        opened,
        device: device_name(&device),
    })
}

fn device_name(device: &cpal::Device) -> Option<String> {
    Some(device.to_string())
}

/// The system's default speaker now.
fn default_device() -> Option<String> {
    cpal::default_host()
        .default_output_device()
        .as_ref()
        .and_then(device_name)
}

/// The second of the source being heard: the stretch's read point (source samples), less what waits in the ring
/// (`pending`, output samples) and in the device (`unheard` seconds), both at `speed`; held at the point the last play
/// or seek started from until its audio is out, and within the clip.
fn heard_seconds(
    read: f64,
    pending: usize,
    unheard: f64,
    speed: f32,
    start: f64,
    duration: f64,
) -> f64 {
    let ahead = (pending as f64 / RATE as f64 + unheard) * f64::from(speed);
    (read / RATE as f64 - ahead).clamp(start.min(duration), duration)
}

/// Fades out what was sounding when a flush cuts it: 5 ms.
const FADE_SECONDS: f64 = 0.005;

/// The callback's side of the ring: linear resampling to the device rate, dropping what a flush discarded and fading
/// out over [`FADE_SECONDS`] what was sounding, so a pause or seek makes no click. What it takes from the ring also
/// goes to a share of the screen, as the desktop client's browser-side media does (`dc_media::screen::AppAudio`).
struct Feed {
    consumer: rtrb::Consumer<[f32; 2]>,
    share: dc_media::screen::AppAudio,
    shared: Arc<Shared>,
    step: f64,
    phase: f64,
    previous: [f32; 2],
    next: [f32; 2],
    primed: bool,
    taken: u64,
    last: [f32; 2],
    fade_from: [f32; 2],
    fade_left: usize,
    fade_frames: usize,
}

impl Feed {
    fn new(consumer: rtrb::Consumer<[f32; 2]>, shared: Arc<Shared>, step: f64) -> Self {
        Self {
            consumer,
            share: dc_media::screen::AppAudio::new(),
            shared,
            step,
            phase: 0.,
            previous: [0.; 2],
            next: [0.; 2],
            primed: false,
            taken: 0,
            last: [0.; 2],
            fade_from: [0.; 2],
            fade_left: 0,
            fade_frames: ((RATE as f64 / step) * FADE_SECONDS).round().max(1.) as usize,
        }
    }

    fn pop(&mut self) -> [f32; 2] {
        match self.consumer.pop() {
            Ok(frame) => {
                self.taken += 1;
                self.share.push_stereo(&frame);
                frame
            }
            Err(_) => [0.; 2],
        }
    }

    fn fill(&mut self, data: &mut [f32], channels: usize) {
        let discard = self.shared.discard_until.load(Ordering::Acquire);
        if self.taken < discard {
            while self.taken < discard && self.consumer.pop().is_ok() {
                self.taken += 1;
            }
            // What was sounding fades out under what comes next.
            self.fade_from = self.last;
            self.fade_left = self.fade_frames;
            self.primed = false;
            self.phase = 0.;
        }
        for frame in data.chunks_mut(channels) {
            if !self.primed {
                self.previous = self.pop();
                self.next = self.pop();
                self.primed = true;
            }
            let phase = self.phase as f32;
            let mut heard = [0, 1]
                .map(|side| self.previous[side] + (self.next[side] - self.previous[side]) * phase);
            self.phase += self.step;
            while self.phase >= 1. {
                self.phase -= 1.;
                self.previous = self.next;
                self.next = self.pop();
            }
            if self.fade_left > 0 {
                let old = self.fade_left as f32 / self.fade_frames as f32;
                heard = [0, 1].map(|side| heard[side] * (1. - old) + self.fade_from[side] * old);
                self.fade_left -= 1;
            }
            self.last = heard;
            if let [only] = frame {
                *only = (heard[0] + heard[1]) * 0.5;
            } else {
                // Speakers past the first pair repeat it.
                for (index, slot) in frame.iter_mut().enumerate() {
                    *slot = heard[index % 2];
                }
            }
        }
        self.shared.taken.store(self.taken, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_live_mix_matches_the_full_buffer_through_seeks_and_a_change_of_speed() {
        let a: Vec<_> = (0..3 * HOP + 144)
            .map(|i| (i as f32 * 0.05).sin())
            .collect();
        let b: Vec<_> = (0..6 * HOP + 16).map(|i| (i as f32 * 0.11).cos()).collect();
        let c: Vec<_> = (0..2 * HOP)
            .map(|i| (i as f32 * 0.04).sin() * 0.875)
            .collect();
        let mut full = vec![0.0f32; b.len()];
        for track in [&a, &b, &c] {
            for (v, x) in full.iter_mut().zip(track) {
                *v += x;
            }
        }
        for x in &mut full {
            *x = x.clamp(-1., 1.);
        }
        let tracks: Vec<_> = [a, b, c].into_iter().map(PreviewTrack::from_mono).collect();
        let first = Arc::downgrade(&tracks[0]);
        let one = Mix::playback(vec![tracks[0].clone()]);
        assert_eq!(one.len(), tracks[0].len());
        assert_eq!(Arc::strong_count(&tracks[0]), 2);
        drop(one);
        let source = Mix::playback(tracks);
        assert_eq!(source.len(), full.len());
        assert!(source.is_complete());
        let Playback::Mixed(mix) = &source else {
            panic!()
        };
        let (mut reference, mut streaming) = (Stretch::default(), Stretch::default());
        for start in [0, HOP + 55, 6 * HOP, 13] {
            reference.seek(start);
            streaming.seek(start);
            for speed in [1.0, 1.0, 1.5, 1.5, 0.75, 1.0] {
                let a = reference.next(full.as_slice(), speed);
                let b = streaming.next(mix.as_ref(), speed);
                assert_eq!(a, b);
                assert_eq!(
                    reference.finished(full.as_slice()),
                    streaming.finished(mix.as_ref())
                );
            }
        }

        let mut worker = Worker::new(true, Arc::new(Mutex::new(Status::default())));
        worker.apply(Command::Play {
            key: "mixed".into(),
            clip: source,
            from: 0.,
            seq: 1,
        });
        worker.apply(Command::Seek(0.04));
        worker.owed = HOP as f64;
        worker.render();
        assert!(worker.rendered >= HOP as u64);
        assert!(first.upgrade().is_some());
        worker.apply(Command::Stop(Some("mixed".into())));
        assert!(first.upgrade().is_none());
    }

    #[test]
    fn compressed_tracks_are_exact_through_speed_changes_and_backward_seeks() {
        use dc_clips::audio::{encode_stereo_packets, decode_track_mono};
        let pcm = (0..(HOP * 2 * 127))
            .map(|x| (x as f32 * 0.043).sin() * 0.83)
            .collect::<Vec<_>>();
        let (skip, packets) = encode_stereo_packets(&pcm);
        let full = decode_track_mono(2, skip, &packets);
        let track = PreviewTrack::build(2, skip, packets, || false).unwrap();
        assert!(track.is_indexed());
        let weak = Arc::downgrade(&track);
        let Playback::Mixed(mix) = Mix::playback(vec![track]) else {
            panic!()
        };
        let (mut expected, mut actual) = (Stretch::default(), Stretch::default());
        for start in [0, HOP * 49 - 31, HOP * 98 + 13, full.len() - 207, HOP * 9] {
            expected.seek(start);
            actual.seek(start);
            for speed in [1.0, 1.5, 1.5, 1.5, 1.5, 2.0, 2.0, 0.75, 0.75, 1.0] {
                let a = expected.next(full.as_slice(), speed);
                let b = actual.next(mix.as_ref(), speed);
                assert_eq!(a, b);
                assert_eq!(
                    actual.finished(mix.as_ref()),
                    expected.finished(full.as_slice())
                );
            }
        }
        drop(mix);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn unloading_an_editor_frees_its_samples_but_not_a_newer_message() {
        let mut worker = Worker::new(true, Arc::new(Mutex::new(Status::default())));
        let clip = Arc::new(Clip::from_samples(vec![0.25; 480]));
        let weak = Arc::downgrade(&clip);
        worker.apply(Command::Play {
            key: "editor".into(),
            clip: Playback::Single(clip),
            from: 0.,
            seq: 1,
        });
        worker.apply(Command::Pause);
        assert!(weak.upgrade().is_some());
        worker.apply(Command::Stop(Some("editor".into())));
        assert!(weak.upgrade().is_none());
        worker.apply(Command::Play {
            key: "message".into(),
            clip: Playback::Single(Arc::new(Clip::from_samples(vec![0.; 480]))),
            from: 0.,
            seq: 2,
        });
        worker.apply(Command::Stop(Some("editor".into())));
        assert!(worker.playing);
        assert_eq!(worker.key.as_deref(), Some("message"));
    }

    /// The worker waits for commands without waking while nothing plays and no speaker is held, renders every
    /// [`TICK`] while a message plays, and wakes once to let a held speaker go.
    #[test]
    fn an_idle_worker_sleeps_until_a_command() {
        let now = Instant::now();
        let mut worker = Worker::new(true, Arc::new(Mutex::new(Status::default())));
        assert_eq!(worker.wake_in(now), None);
        worker.playing = true;
        assert_eq!(worker.wake_in(now), Some(TICK));
        worker.playing = false;
        worker.idle_since = Some(now);
        // A silent worker holds no speaker.
        assert_eq!(worker.wake_in(now), None);
    }

    /// A silent engine answers a play at once after sitting idle: the blocking wait is woken by the command.
    #[test]
    fn a_command_wakes_an_idle_engine() {
        let engine = Engine::start(true);
        std::thread::sleep(Duration::from_millis(50));
        let seq = engine.play("idle", Arc::new(Clip::from_samples(tone(1., 440.))), 0.);
        let started = Instant::now();
        while engine.status().play_seq != seq {
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "the play was not applied"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(engine.status().playing);
        engine.stop();
    }

    fn tone(seconds: f32, hertz: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize)
            .map(|index| 0.5 * (std::f32::consts::TAU * hertz * index as f32 / RATE as f32).sin())
            .collect()
    }

    fn render_all(source: &[f32], speed: f32) -> Vec<f32> {
        let mut stretch = Stretch::default();
        let mut out = Vec::new();
        while !stretch.finished(source) {
            out.extend(stretch.next(source, speed));
        }
        out
    }

    fn crossings(samples: &[f32]) -> usize {
        samples
            .windows(2)
            .filter(|pair| pair[0] < 0. && pair[1] >= 0.)
            .count()
    }

    #[test]
    fn normal_speed_copies_the_source() {
        let source = tone(1., 440.);
        let out = render_all(&source, 1.);
        assert_eq!(&out[..source.len()], &source[..]);
        assert!(out.len() - source.len() < HOP);
    }

    #[test]
    fn faster_and_slower_change_the_length_and_keep_the_pitch() {
        let source = tone(2., 440.);
        for speed in [0.75f32, 1.5, 2.] {
            let out = render_all(&source, speed);
            let expected = source.len() as f32 / speed;
            assert!(
                (out.len() as f32 - expected).abs() < 2. * HOP as f32,
                "speed {speed}: {} samples, expected {expected}",
                out.len()
            );
            // Half a second from the middle keeps 440 cycles per second of output, which is what pitch preservation means.
            let middle = &out[out.len() / 4..out.len() / 4 + RATE / 2];
            let cycles = crossings(middle);
            assert!(
                (215..=225).contains(&cycles),
                "speed {speed}: {cycles} cycles in half a second"
            );
            let energy = middle.iter().map(|s| s * s).sum::<f32>() / (RATE / 2) as f32;
            assert!(
                (0.10..0.15).contains(&energy),
                "speed {speed}: mean square {energy}"
            );
        }
    }

    /// A 440 Hz tone on the left and a 300 Hz one on the right, interleaved.
    fn two_tones(seconds: f32) -> Vec<f32> {
        tone(seconds, 440.)
            .into_iter()
            .zip(tone(seconds, 300.))
            .flat_map(|(left, right)| [left, right])
            .collect()
    }

    fn channels_of(clip: &Clip, speed: f32) -> (Vec<f32>, Vec<f32>) {
        clip.with_sound(|source| {
            let mut stretch = Stretch::default();
            let (mut left, mut right) = (Vec::new(), Vec::new());
            while !stretch.finished(source) {
                let mix = stretch.next(source, speed);
                assert_eq!(mix.len(), stretch.side.len());
                left.extend(mix.iter().zip(&stretch.side).map(|(mix, side)| mix + side));
                right.extend(mix.iter().zip(&stretch.side).map(|(mix, side)| mix - side));
            }
            (left, right)
        })
    }

    #[test]
    fn a_stereo_sound_keeps_its_channels_at_every_speed() {
        let source = two_tones(2.);
        let clip = Clip::from_stereo(&source);
        let (left, right) = channels_of(&clip, 1.);
        for (index, pair) in source.as_chunks::<2>().0.iter().enumerate() {
            assert!((left[index] - pair[0]).abs() < 1e-4 && (right[index] - pair[1]).abs() < 1e-4);
        }
        for speed in [0.75f32, 1.5, 2.] {
            let (left, right) = channels_of(&clip, speed);
            let from = left.len() / 4;
            for (channel, cycles) in [(&left, 220), (&right, 150)] {
                let heard = crossings(&channel[from..from + RATE / 2]);
                assert!(
                    heard.abs_diff(cycles) <= 6,
                    "speed {speed}: {heard} cycles, expected {cycles}"
                );
            }
        }
    }

    #[test]
    fn a_growing_sound_holds_a_side_only_once_its_channels_differ() {
        let (clip, writer) = Clip::growing(RATE);
        writer.push_stereo(&[0.5; 100], &[0.; 100]);
        assert!(clip.with_sound(|sound| !sound.is_stereo()));
        writer.push_stereo(&[0.5; 100], &[0.25; 100]);
        writer.push(&[0.5; 100]);
        writer.push_stereo(&[0.5; 100], &[-0.25; 100]);
        clip.with_sound(|sound| {
            assert_eq!(sound.count(), 400);
            for (index, side) in [(99, 0.), (100, 0.25), (250, 0.), (300, -0.25), (400, 0.)] {
                assert!((sound.side(index) - side).abs() < 1e-4, "at {index}");
            }
        });
        // Both channels of a stereo file alike: held as one.
        assert!(Clip::from_stereo(&[0.3; 200]).with_sound(|sound| !sound.is_stereo()));
    }

    /// Each channel goes to its own speaker, a mono speaker gets both, and further speakers repeat the pair.
    #[test]
    fn the_speakers_get_their_own_channels() {
        for (channels, expected) in [
            (1, vec![0.25]),
            (2, vec![0.5, 0.]),
            (6, vec![0.5, 0., 0.5, 0., 0.5, 0.]),
        ] {
            let (mut producer, consumer) = rtrb::RingBuffer::<[f32; 2]>::new(RATE);
            for _ in 0..100 {
                producer.push([0.5, 0.]).unwrap();
            }
            let mut out = vec![0f32; 20 * channels];
            Feed::new(consumer, Arc::new(Shared::default()), 1.).fill(&mut out, channels);
            assert!(out.chunks(channels).all(|frame| frame == expected));
        }
    }

    #[test]
    fn seeking_restarts_the_stretch_there() {
        let source = tone(2., 440.);
        let mut stretch = Stretch::default();
        stretch.seek(RATE);
        let hop = stretch.next(source.as_slice(), 1.5);
        assert_eq!(hop.len(), HOP);
        assert!((stretch.position - (RATE + HOP * 3 / 2) as f64).abs() < 1.);
        assert!(!stretch.finished(source.as_slice()));
        stretch.seek(source.len());
        assert!(stretch.finished(source.as_slice()));
    }

    #[test]
    fn a_streamed_sound_is_stretched_as_the_whole_one_is() {
        use crate::stream::tests::{File, until, wav};
        let file = wav(20., 44_100);
        let whole = Clip::from_file(file.clone()).unwrap();
        let clip = File::new(file).clip();
        let stream = clip.streamed.as_ref().unwrap();
        for speed in [0.5, 1.5, 2., 3.5] {
            let (mut of_whole, mut of_stream) = (Stretch::default(), Stretch::default());
            of_whole.seek(3 * RATE);
            of_stream.seek(3 * RATE);
            while !of_whole.finished(&whole.sound) {
                let place = of_stream.position;
                until("the samples", || clip.ready(place / RATE as f64, 0.2));
                let expected = of_whole.next(&whole.sound, speed);
                let got = stream
                    .read(place as usize, |window, _| of_stream.next(window, speed))
                    .unwrap();
                let far = |a: &[f32], b: &[f32]| {
                    a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max)
                };
                assert_eq!(of_whole.position, of_stream.position);
                assert!(far(&expected, &got) < 1e-6, "{speed} at {place}");
                assert!(far(&of_whole.side, &of_stream.side) < 1e-6, "{speed} at {place}");
            }
        }
    }

    #[test]
    fn the_silent_engine_plays_a_message_by_state_and_counts() {
        let engine = Engine::start(true);
        let clip = Arc::new(Clip::from_samples(tone(0.5, 300.)));
        assert_eq!(clip.seconds(), 0.5);
        engine.set_speed(2.);
        engine.play("a", clip.clone(), 0.);
        std::thread::sleep(Duration::from_millis(100));
        let early = engine.status();
        assert_eq!(early.key.as_deref(), Some("a"));
        assert!(early.playing && !early.ended, "{early:?}");
        assert!(early.position > 0.05 && early.position < 0.5, "{early:?}");
        assert!(early.rendered > 0);
        // At 2x the half-second message is over in about a quarter of a second.
        std::thread::sleep(Duration::from_millis(400));
        let done = engine.status();
        assert!(done.ended && !done.playing, "{done:?}");
        assert!((done.position - 0.5).abs() < 1e-9);
        let rendered = done.rendered as f64 / RATE as f64;
        assert!((0.2..0.32).contains(&rendered), "{rendered} s rendered");
        // Pausing and seeking: a paused engine renders nothing more.
        engine.play("b", clip, 0.1);
        engine.pause();
        std::thread::sleep(Duration::from_millis(60));
        let paused = engine.status();
        assert!(!paused.playing);
        let held = paused.rendered;
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(engine.status().rendered, held);
        engine.seek(0.4);
        std::thread::sleep(Duration::from_millis(40));
        assert!((engine.status().position - 0.4).abs() < 0.05);
        engine.stop();
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(engine.status().key, None);
    }

    /// A pause or seek on the open stream: what was queued before it is dropped, nothing more, and what was sounding
    /// fades into what comes next instead of being cut (no click); the stream is never reopened for it.
    #[test]
    fn a_flush_drops_the_queue_on_the_open_stream_and_fades_without_a_click() {
        let (mut producer, consumer) = rtrb::RingBuffer::<[f32; 2]>::new(RATE);
        let shared = Arc::new(Shared::default());
        let mut feed = Feed::new(consumer, shared.clone(), 1.);
        for _ in 0..2000 {
            producer.push([0.5; 2]).unwrap();
        }
        let mut out = vec![0f32; 400];
        feed.fill(&mut out, 1);
        assert!(out[10..].iter().all(|s| (*s - 0.5).abs() < 1e-6));
        // Seek: the 1600 samples of the old place still queued are dropped, the new place follows.
        let before = 2000u64;
        shared.discard_until.store(before, Ordering::Release);
        for _ in 0..2000 {
            producer.push([-0.25; 2]).unwrap();
        }
        let mut after = vec![0f32; 1000];
        feed.fill(&mut after, 1);
        let mut previous = out[399];
        let mut largest_step = 0f32;
        for sample in &after {
            largest_step = largest_step.max((sample - previous).abs());
            previous = *sample;
        }
        assert!(largest_step < 0.01, "a step of {largest_step} is a click");
        let fade = feed.fade_frames;
        assert!(after[fade + 2..].iter().all(|s| (*s + 0.25).abs() < 1e-6));
        // Everything before the flush was taken (dropped), and only what played after it counts beyond that.
        let taken = shared.taken.load(Ordering::Acquire);
        assert!(taken > before && taken <= before + 1002, "{taken}");
    }

    #[test]
    fn seek_past_the_downloaded_audio_keeps_its_target_through_pause() {
        let (clip, writer) = Clip::growing(4 * RATE);
        writer.push(&vec![0.; RATE]);
        let mut worker = Worker::new(true, Arc::new(Mutex::new(Status::default())));
        worker.apply(Command::Play {
            key: "video".into(),
            clip: Playback::Single(Arc::new(clip)),
            from: 3.,
            seq: 1,
        });
        worker.render();
        assert!(worker.playing && !worker.ended);
        assert_eq!(worker.rendered, 0);
        assert_eq!(worker.heard_position(), 3.);
        worker.apply(Command::Pause);
        assert_eq!(worker.start, 3.);
        writer.push(&vec![0.; 3 * RATE]);
        writer.finish();
        assert_eq!(worker.heard_position(), 3.);
        worker.apply(Command::Seek(8.));
        assert_eq!(worker.heard_position(), 4.);
    }

    #[test]
    fn the_position_is_what_is_heard_not_what_was_rendered() {
        // Two seconds read, 100 ms in the ring and 50 ms in the device: 1.85 s is being heard.
        let heard = heard_seconds(2. * RATE as f64, RATE / 10, 0.05, 1., 0., 10.);
        assert!((heard - 1.85).abs() < 1e-9, "{heard}");
        // At double speed the same queue is twice as much of the source.
        let fast = heard_seconds(2. * RATE as f64, RATE / 10, 0.05, 2., 0., 10.);
        assert!((fast - 1.7).abs() < 1e-9, "{fast}");
        // Right after a seek to 1.95 s, the new audio is not out yet: the position stays at the seek point.
        let sought = heard_seconds(2. * RATE as f64, RATE / 10, 0.05, 1., 1.95, 10.);
        assert!((sought - 1.95).abs() < 1e-9, "{sought}");
        // The device's part runs down between callbacks: 40 ms away at the callback, 15 ms later 25 ms remain.
        let unheard = unheard_at(40_000_000, 1_000_000_000, 1_015_000_000);
        assert!((unheard - 0.025).abs() < 1e-9, "{unheard}");
        assert_eq!(unheard_at(40_000_000, 1_000_000_000, 2_000_000_000), 0.);
    }

    /// A voice message muxed by another encoder (libopus through ffmpeg: stereo, 44.1 kHz source, several packets a
    /// page, its own tags) plays at its own length.
    #[test]
    fn a_voice_message_from_another_encoder_plays() {
        let bytes = include_bytes!("../../../tests/fixtures/voice_message_libopus_stereo.ogg");
        let clip = Clip::from_ogg(bytes).expect("decodes");
        assert!((clip.seconds() - 1.5).abs() < 0.01, "{}", clip.seconds());
        let energy =
            clip.samples().iter().map(|s| s * s).sum::<f32>() / clip.samples().len() as f32;
        // ffmpeg's sine is 1/8 of full scale, upmixed to stereo at -3 dB: a mean square of about 0.0039.
        assert!((0.003..0.005).contains(&energy), "mean square {energy}");
    }

    /// Audio that is not Ogg Opus sent as a voice message (an uploaded mp3 under `voice-message.ogg`) is refused by
    /// the Ogg reader and still plays, as the official `<audio>` player plays it.
    #[test]
    fn a_voice_message_that_is_not_ogg_opus_still_plays() {
        let bytes = include_bytes!("../../../tests/fixtures/voice_message_not_ogg.mp3");
        assert!(Clip::from_ogg(bytes).is_err());
        let clip = Clip::from_voice_message(bytes.to_vec()).expect("decodes");
        assert!((clip.seconds() - 1.5).abs() < 0.1, "{}", clip.seconds());
        assert!(Clip::from_voice_message(b"not audio at all".to_vec()).is_err());
    }
}
