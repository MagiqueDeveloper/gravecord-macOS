//! Decoding a long sound while it plays. Only a window of samples around the playhead is held, so the memory it takes
//! does not grow with its length; a seek outside the window decodes again from the new place.
//!
//! [`Decoder`] reads the packets of a file that may still be arriving and gives 48 kHz samples with their place in the
//! sound, the same ones the whole decode of `sound` gives. [`Stream`] runs it on a thread of its own, just far enough
//! ahead of what the player asked for last.

use crate::aac::TrackDecoder;
use crate::sound::split_frame;
use std::io::{ErrorKind, Read, Seek};
use std::sync::{
    Arc, Condvar, Mutex, MutexGuard,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use symphonia::core::{
    audio::SampleBuffer,
    codecs::{CODEC_TYPE_MP3, CODEC_TYPE_NULL, CODEC_TYPE_OPUS, CODEC_TYPE_VORBIS, CodecParameters},
    errors::Error as DecodeError,
    formats::{FormatOptions, FormatReader, Packet, SeekMode, SeekTo},
    io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions},
    meta::MetadataOptions,
    probe::Hint,
    units::{Time, TimeBase},
};
use tracing::warn;

const RATE: usize = 48_000;
/// What stays decoded behind the playhead: a pause goes back by what the speaker had not played yet.
const BEHIND: usize = 2 * RATE;
/// Decoding goes on once less than the first is left ahead of the playhead, up to the second.
const AHEAD_LOW: usize = 4 * RATE;
const AHEAD_HIGH: usize = 8 * RATE;
/// A place this far past the end of the window is decoded up to; one farther is sought.
const SKIP: usize = 3 * RATE;
/// The time stretch reads a little before the place it plays.
const LEAD_IN: usize = 1920;
/// How far before its target a seek starts decoding, in seconds: what a decoder keeps from the packets before (the bit
/// reservoir and the filter bank of an mp3, the prediction of Opus) is as good as in a decode from the start by then.
const PREROLL: f64 = 1.;

/// Whether a read that waits for bytes should give up: the sound was let go, or another place of it is wanted.
pub type Cancel = Arc<dyn Fn() -> bool + Send + Sync>;

/// A sound file, or a file with a sound track, that may still be arriving.
pub trait Media: Send + 'static {
    /// Reads that wait for the bytes, and fail once `cancel` says so.
    type Reader: Read + Seek + Send + Sync + 'static;

    fn reader(&self, cancel: Cancel) -> Self::Reader;

    /// The length the demuxer scans for the file's parts, when known.
    fn size(&self) -> Option<u64>;

    /// Whether the demuxer may go to another place of the file. Without, it reads from the start on and never waits
    /// for the file's end.
    fn seekable(&self) -> bool {
        self.size().is_some()
    }

    /// Whether the first `end` bytes are in.
    fn has(&self, end: u64) -> bool;
}

/// The packets of a sound track that the caller finds in the file itself.
pub trait TrackPackets: Send + 'static {
    /// When the first packet plays, when that is known without reading it: then nothing is read until the sound is
    /// wanted.
    fn first_time(&self) -> Option<f64> {
        None
    }

    /// The next packet and when it plays, in seconds; `None` at the end.
    fn next(&mut self, cancel: &Cancel) -> std::io::Result<Option<(Vec<u8>, f64)>>;

    /// Goes to the last packet that plays at `seconds` or before.
    fn seek(&mut self, seconds: f64, cancel: &Cancel) -> std::io::Result<()>;
}

/// Why no packet came.
#[derive(Debug)]
enum Stop {
    /// The place is not in the file, or not reachable from here.
    Place,
    /// The bytes did not come, or the file is damaged where it starts.
    Failed(String),
}

fn read_failed(error: std::io::Error) -> Stop {
    if error.kind() == ErrorKind::UnexpectedEof {
        Stop::Place
    } else {
        Stop::Failed(error.to_string())
    }
}

trait Packets: Send {
    /// The next packet and when it plays, in seconds of the file's own clock.
    fn next(&mut self) -> Result<Option<(Packet, f64)>, Stop>;

    /// Goes to a packet that plays at `seconds` or before.
    fn seek(&mut self, seconds: f64) -> Result<(), Stop>;
}

type Open = Box<dyn Fn() -> Result<Box<dyn Packets>, String> + Send>;

struct FilePackets {
    format: Box<dyn FormatReader>,
    track: u32,
    clock: TimeBase,
    /// For an mp3, whether the bytes up to this share of the file are in: its frames have no times of their own, so
    /// an exact seek counts them from the start.
    counted: Option<Box<dyn Fn(f64) -> bool + Send>>,
    /// The times are estimates since a seek that did not count.
    estimated: bool,
    seconds: Option<f64>,
}

impl FilePackets {
    fn time(&self, ts: u64) -> f64 {
        let time = self.clock.calc_time(ts);
        time.seconds as f64 + time.frac
    }
}

impl Packets for FilePackets {
    fn next(&mut self) -> Result<Option<(Packet, f64)>, Stop> {
        loop {
            match self.format.next_packet() {
                Ok(packet) if packet.track_id() == self.track => {
                    let time = self.time(packet.ts());
                    return Ok(Some((packet, time)));
                }
                Ok(_) => {}
                Err(DecodeError::IoError(error)) => {
                    return match read_failed(error) {
                        Stop::Place => Ok(None),
                        failed => Err(failed),
                    };
                }
                // A damaged part ends the sound where it is.
                Err(_) => return Ok(None),
            }
        }
    }

    fn seek(&mut self, seconds: f64) -> Result<(), Stop> {
        let share = self.seconds.map_or(0., |all| seconds / all.max(1.));
        let mode = match &self.counted {
            Some(counted) if !counted(share) => SeekMode::Coarse,
            // Counting on from an estimated place keeps its error: a file opened again counts right.
            Some(_) if self.estimated => return Err(Stop::Place),
            _ => SeekMode::Accurate,
        };
        self.estimated |= mode == SeekMode::Coarse;
        let ts = self.clock.calc_timestamp(Time::from(seconds));
        let to = SeekTo::TimeStamp {
            ts,
            track_id: self.track,
        };
        match self.format.seek(mode, to) {
            // A demuxer that only reads forward is already past the place.
            Ok(there) if self.time(there.actual_ts) > seconds + 0.1 => Err(Stop::Place),
            Ok(_) => Ok(()),
            Err(DecodeError::IoError(error)) => Err(read_failed(error)),
            Err(_) => Err(Stop::Place),
        }
    }
}

struct FileSource<R> {
    inner: R,
    len: Option<u64>,
    seekable: bool,
}

impl<R: Read> Read for FileSource<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for FileSource<R> {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(to)
    }
}

impl<R: Read + Seek + Send + Sync> MediaSource for FileSource<R> {
    fn is_seekable(&self) -> bool {
        self.seekable
    }

    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}

fn probe(source: Box<dyn MediaSource>) -> Result<Box<dyn FormatReader>, String> {
    let options = MediaSourceStreamOptions {
        buffer_len: crate::sound::STREAM_READ_AHEAD,
    };
    symphonia::default::get_probe()
        .format(
            &Hint::new(),
            MediaSourceStream::new(source, options),
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map(|probed| probed.format)
        .map_err(|error| match error {
            DecodeError::IoError(error) if error.kind() != ErrorKind::UnexpectedEof => {
                error.to_string()
            }
            _ => "Not a sound file".to_owned(),
        })
}

/// The sound track to play: `preferred` when it is one, else the first.
fn sound_track(format: &dyn FormatReader, preferred: Option<u32>) -> Option<(u32, CodecParameters)> {
    let sound = |params: &CodecParameters| params.codec != CODEC_TYPE_NULL;
    let tracks = format.tracks();
    tracks
        .iter()
        .find(|track| Some(track.id) == preferred && sound(&track.codec_params))
        .or_else(|| tracks.iter().find(|track| sound(&track.codec_params)))
        .map(|track| (track.id, track.codec_params.clone()))
}

fn clock_of(params: &CodecParameters) -> TimeBase {
    params
        .time_base
        .unwrap_or_else(|| TimeBase::new(1, params.sample_rate.unwrap_or(RATE as u32)))
}

struct GivenPackets<P> {
    packets: Arc<Mutex<P>>,
    cancel: Cancel,
}

impl<P: TrackPackets> Packets for GivenPackets<P> {
    fn next(&mut self) -> Result<Option<(Packet, f64)>, Stop> {
        let mut packets = self.packets.lock().map_err(|_| Stop::Place)?;
        match packets.next(&self.cancel) {
            Ok(packet) => Ok(packet.map(|(data, seconds)| {
                (Packet::new_from_boxed_slice(0, 0, 0, data.into_boxed_slice()), seconds)
            })),
            Err(error) => Err(read_failed(error)),
        }
    }

    fn seek(&mut self, seconds: f64) -> Result<(), Stop> {
        let mut packets = self.packets.lock().map_err(|_| Stop::Place)?;
        packets.seek(seconds, &self.cancel).map_err(read_failed)
    }
}

/// What a codec gives for a packet.
enum PacketSound<'a> {
    /// Interleaved samples, their rate and their channels. Of the packet before while the codec holds one back.
    Samples(&'a [f32], u32, usize),
    /// The codec holds the packet back; its samples come with the next.
    Held,
    /// A bad packet, skipped as players do.
    Skipped,
}

enum Codec {
    /// Symphonia has no Opus decoder.
    Opus(opus2::Decoder, Vec<f32>),
    Other(TrackDecoder, Option<SampleBuffer<f32>>),
}

const OPUS_CHANNELS: usize = 2;

impl Codec {
    fn new(params: &CodecParameters) -> Result<Self, &'static str> {
        if params.codec == CODEC_TYPE_OPUS {
            let decoder = opus2::Decoder::new(RATE as u32, opus2::Channels::Stereo)
                .map_err(|_| "The Opus decoder is unavailable")?;
            // The longest Opus packet is 120 ms.
            return Ok(Self::Opus(decoder, vec![0.; 5760 * OPUS_CHANNELS]));
        }
        TrackDecoder::open(params).map(|decoder| Self::Other(decoder, None))
    }

    /// The samples of `packet`, or those held back at the end without one.
    fn decode(&mut self, packet: Option<&Packet>) -> Result<PacketSound<'_>, Stop> {
        match self {
            Self::Opus(decoder, frame) => {
                let decoded =
                    packet.map(|packet| decoder.decode_float(&packet.data, frame, false));
                Ok(match decoded {
                    Some(Ok(count)) => {
                        PacketSound::Samples(&frame[..count * OPUS_CHANNELS], RATE as u32, OPUS_CHANNELS)
                    }
                    _ => PacketSound::Skipped,
                })
            }
            Self::Other(decoder, converted) => {
                let decoded = match packet {
                    Some(packet) => decoder.decode(packet),
                    None => Ok(decoder.finish()),
                };
                let buffer = match decoded {
                    Ok(Some(buffer)) => buffer,
                    Ok(None) => return Ok(PacketSound::Held),
                    Err(DecodeError::DecodeError(_)) => return Ok(PacketSound::Skipped),
                    Err(_) => return Err(Stop::Failed("The sound file is damaged".to_owned())),
                };
                let spec = *buffer.spec();
                let channels = spec.channels.count();
                if converted
                    .as_ref()
                    .is_none_or(|held| held.capacity() < buffer.capacity() * channels)
                {
                    *converted = Some(SampleBuffer::new(buffer.capacity() as u64, spec));
                }
                Ok(converted.as_mut().map_or(PacketSound::Skipped, |held| {
                    held.copy_interleaved_ref(buffer);
                    PacketSound::Samples(held.samples(), spec.rate, channels)
                }))
            }
        }
    }
}

/// Resamples linearly to 48 kHz as `sound::render` does to a whole sound. Every sample is worked out from its place in
/// the sound, so it comes out the same wherever the decoding started.
#[derive(Default)]
struct Placed {
    rate: u32,
    /// The place of the next source frame.
    frame: usize,
    /// The place of the next sample at 48 kHz.
    out: usize,
    /// The source frames the next samples lie between, the last of them at `frame - 1`.
    held: Vec<[f32; 2]>,
    stereo: bool,
    mix: Vec<f32>,
    side: Vec<f32>,
}

impl Placed {
    fn step(&self) -> f64 {
        f64::from(self.rate) / RATE as f64
    }

    /// Starts over with the source frame `frame`.
    fn start(&mut self, rate: u32, frame: usize) {
        self.rate = rate.max(1);
        self.frame = frame;
        self.out = (frame as f64 / self.step()).ceil() as usize;
        self.held.clear();
    }

    /// Takes in the next frames; the samples up to them are in `mix` and `side`, from the place returned on.
    fn push(&mut self, interleaved: &[f32], channels: usize) -> usize {
        let channels = channels.max(1);
        self.stereo = channels > 1;
        if let Some(last) = self.held.last().copied() {
            self.held.clear();
            self.held.push(last);
        }
        self.held
            .extend(interleaved.chunks_exact(channels).map(split_frame));
        self.frame += interleaved.len() / channels;
        self.emit(self.frame.saturating_sub(1) as f64)
    }

    /// The samples after the last frame, which has none to lean on: up to the sound's end, returned second.
    fn finish(&mut self) -> (usize, usize) {
        if let Some(last) = self.held.last().copied() {
            self.held.push(last);
        }
        let end = (self.frame as f64 / self.step()).floor() as usize;
        let from = self.out;
        self.mix.clear();
        self.side.clear();
        if !self.held.is_empty() {
            let first = self.frame + 1 - self.held.len();
            while self.out < end {
                self.sample(first);
            }
        }
        (from, end)
    }

    fn emit(&mut self, up_to: f64) -> usize {
        let from = self.out;
        self.mix.clear();
        self.side.clear();
        let (step, first) = (self.step(), self.frame - self.held.len());
        while (self.out as f64 * step) < up_to {
            self.sample(first);
        }
        from
    }

    /// One sample, `first` being the place of the first frame held.
    fn sample(&mut self, first: usize) {
        let position = self.out as f64 * self.step();
        let at = position.floor() as usize;
        let fraction = (position - at as f64) as f32;
        let index = at.saturating_sub(first).min(self.held.len() - 1);
        let next = (index + 1).min(self.held.len() - 1);
        let (a, b) = (self.held[index], self.held[next]);
        let between = |part: usize| a[part] + (b[part] - a[part]) * fraction;
        self.mix.push(between(0).clamp(-1., 1.));
        if self.stereo {
            self.side.push(between(1));
        }
        self.out += 1;
    }
}

/// What a decoder's readers look at to give up.
#[derive(Default)]
struct Interrupt {
    stopped: AtomicBool,
    /// How many jumps were asked for, and the one the decoder works on.
    asked: AtomicUsize,
    serving: AtomicUsize,
}

impl Interrupt {
    fn raised(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
            || self.asked.load(Ordering::Acquire) != self.serving.load(Ordering::Acquire)
    }
}

enum Block {
    /// Samples from this place on.
    From(usize),
    /// The last samples, from the first place on, and the sound's length.
    Last(usize, usize),
}

/// The sound of a file, decoded from any place on.
pub struct Decoder {
    open: Open,
    /// `None` after a read broke off: a demuxer cannot go on from there.
    packets: Option<Box<dyn Packets>>,
    /// A packet read to see where the sound goes on, to be decoded next.
    pending: Option<(Packet, f64)>,
    params: CodecParameters,
    /// The file counts its packets' times in milliseconds (Matroska), and the packets are all of one length.
    rounded: bool,
    codec: Codec,
    placed: Placed,
    /// The place of the next packet is not known yet, after a seek or at the start.
    unplaced: bool,
    /// When the packet plays that the codec held back since.
    held: Option<f64>,
    /// The last packet was read, and what the codec held back is out.
    ended: bool,
    /// When the file's first packet plays, on its own clock.
    origin: f64,
    /// Decoding since the file was opened, without a seek.
    from_start: bool,
    /// The length in samples the file's header gives or its size suggests.
    len: Option<usize>,
    interrupt: Arc<Interrupt>,
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoder").field("len", &self.len).finish_non_exhaustive()
    }
}

impl Decoder {
    /// Opens the sound track `track` of a file, or its first one. Waits for the bytes that tell what the file is.
    pub fn open(media: impl Media, track: Option<u32>) -> Result<Self, String> {
        let interrupt = Arc::new(Interrupt::default());
        let cancel: Cancel = {
            let interrupt = Arc::clone(&interrupt);
            Arc::new(move || interrupt.raised())
        };
        let media = Arc::new(Mutex::new(media));
        let format = move || -> Result<(FilePackets, CodecParameters), String> {
            let held = media.lock().map_err(|_| "file lock poisoned")?;
            let source = FileSource {
                inner: held.reader(Arc::clone(&cancel)),
                len: held.size(),
                seekable: held.seekable(),
            };
            let len = source.len;
            drop(held);
            let format = probe(Box::new(source))?;
            let (track, params) =
                sound_track(&*format, track).ok_or("The file has no audio track")?;
            let clock = clock_of(&params);
            let seconds = params.n_frames.map(|frames| {
                let time = clock.calc_time(frames);
                time.seconds as f64 + time.frac
            });
            let counted = (params.codec == CODEC_TYPE_MP3).then(|| {
                let media = Arc::clone(&media);
                Box::new(move |share: f64| {
                    let end = len.map(|len| (len as f64 * share.min(1.)) as u64 + 64 * 1024);
                    media.lock().is_ok_and(|media| {
                        end.is_some_and(|end| media.has(end.min(len.unwrap_or(end))))
                    })
                }) as Box<dyn Fn(f64) -> bool + Send>
            });
            Ok((
                FilePackets {
                    format,
                    track,
                    clock,
                    counted,
                    estimated: false,
                    seconds,
                },
                params,
            ))
        };
        let (packets, params) = format()?;
        let len = packets.seconds.map(|seconds| (seconds * RATE as f64) as usize);
        let open: Open = Box::new(move || {
            format().map(|(packets, _)| Box::new(packets) as Box<dyn Packets>)
        });
        Self::new(open, Box::new(packets), params, len, interrupt)
    }

    /// The sound track `track` (its 0-based `trak` index) of an MP4 whose packets the caller finds: `header` is the
    /// file's `ftyp` and `moov`, and `seconds` the sound's length when known.
    pub fn of_mp4_track(
        header: Vec<u8>,
        track: u32,
        seconds: Option<f64>,
        packets: impl TrackPackets,
    ) -> Result<Self, String> {
        let format = probe(Box::new(std::io::Cursor::new(header)))?;
        let params = format
            .tracks()
            .iter()
            .find(|found| found.id == track && found.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or("The file has no audio track")?
            .codec_params
            .clone();
        let interrupt = Arc::new(Interrupt::default());
        let cancel: Cancel = {
            let interrupt = Arc::clone(&interrupt);
            Arc::new(move || interrupt.raised())
        };
        let known = packets.first_time();
        let packets = Arc::new(Mutex::new(packets));
        let open: Open = Box::new(move || {
            let mut given = GivenPackets {
                packets: Arc::clone(&packets),
                cancel: Arc::clone(&cancel),
            };
            match given.seek(0.) {
                Ok(()) | Err(Stop::Place) => Ok(Box::new(given) as Box<dyn Packets>),
                Err(Stop::Failed(reason)) => Err(reason),
            }
        });
        let first = open()?;
        let len = seconds.map(|seconds| (seconds * RATE as f64) as usize);
        match known {
            Some(origin) => Self::starting(open, first, params, len, interrupt, (None, origin)),
            None => Self::new(open, first, params, len, interrupt),
        }
    }

    fn new(
        open: Open,
        mut packets: Box<dyn Packets>,
        params: CodecParameters,
        len: Option<usize>,
        interrupt: Arc<Interrupt>,
    ) -> Result<Self, String> {
        let first = match packets.next() {
            Ok(Some(first)) => first,
            Ok(None) | Err(Stop::Place) => return Err("The sound file holds no audio".to_owned()),
            Err(Stop::Failed(reason)) => return Err(reason),
        };
        let origin = first.1;
        Self::starting(open, packets, params, len, interrupt, (Some(first), origin))
    }

    /// `pending` was read from `packets` already; the first packet of the file plays at `origin`.
    fn starting(
        open: Open,
        packets: Box<dyn Packets>,
        params: CodecParameters,
        len: Option<usize>,
        interrupt: Arc<Interrupt>,
        (pending, origin): (Option<(Packet, f64)>, f64),
    ) -> Result<Self, String> {
        let clock = clock_of(&params);
        Ok(Self {
            open,
            packets: Some(packets),
            origin,
            pending,
            codec: Codec::new(&params)?,
            rounded: clock.denom / clock.numer.max(1) <= 1000 && params.codec != CODEC_TYPE_VORBIS,
            params,
            placed: Placed::default(),
            unplaced: true,
            held: None,
            ended: false,
            from_start: true,
            len: len.filter(|&len| len > 0),
            interrupt,
        })
    }

    /// The sound's length in seconds, as the file's header gives it or its size suggests.
    pub fn seconds(&self) -> Option<f64> {
        self.len.map(|len| len as f64 / RATE as f64)
    }

    /// Goes on decoding from a little before the sample `place`, or from the start when the file cannot get nearer.
    fn seek(&mut self, place: usize) -> Result<(), String> {
        let latest = place as f64 / RATE as f64;
        let target = (latest - PREROLL).max(0.);
        self.pending = None;
        // A length that was only estimated can put the target past the end: then a place well before it is decoded
        // from, which finds the end.
        for share in [1., 0.9, 0.7, 0.4, 0.] {
            for opened in [false, true] {
                if opened || self.packets.is_none() {
                    self.packets = None;
                    self.packets = Some((self.open)()?);
                }
                let Some(packets) = self.packets.as_mut() else {
                    continue;
                };
                let at = target * share;
                self.from_start = opened && at == 0.;
                let sought = if self.from_start {
                    Ok(())
                } else {
                    packets.seek(self.origin + at)
                };
                match sought.and_then(|()| packets.next()) {
                    // What comes next must not leave a hole before the place.
                    Ok(Some(next)) if self.from_start || next.1 - self.origin <= latest => {
                        self.pending = Some(next);
                        self.codec = Codec::new(&self.params)?;
                        self.unplaced = true;
                        self.held = None;
                        self.ended = false;
                        return Ok(());
                    }
                    Ok(_) | Err(Stop::Place) => {}
                    Err(Stop::Failed(reason)) => {
                        self.packets = None;
                        return Err(reason);
                    }
                }
            }
        }
        Err("The place was not found in the sound file".to_owned())
    }

    /// Decodes on until samples come out; they are in `self.placed`.
    fn next(&mut self) -> Result<Block, String> {
        loop {
            let packets = self.packets.as_mut().ok_or("The sound file is not open")?;
            let next = match self.pending.take() {
                Some(pending) => Ok(Some(pending)),
                None => packets.next(),
            };
            let (packet, seconds) = match next {
                Ok(Some((packet, seconds))) => (Some(packet), seconds),
                Ok(None) | Err(Stop::Place) if !self.ended => {
                    self.ended = true;
                    (None, 0.)
                }
                Ok(None) | Err(Stop::Place) => {
                    let (from, end) = self.placed.finish();
                    return if self.unplaced {
                        Err("The sound file holds no audio".to_owned())
                    } else {
                        Ok(Block::Last(from, end))
                    };
                }
                Err(Stop::Failed(reason)) => {
                    self.packets = None;
                    return Err(reason);
                }
            };
            let (samples, rate, channels) = match self.codec.decode(packet.as_ref()) {
                Ok(PacketSound::Samples(samples, rate, channels)) => (samples, rate, channels),
                Ok(PacketSound::Held) => {
                    self.held = self.held.or(Some(seconds));
                    continue;
                }
                Ok(PacketSound::Skipped) => continue,
                Err(Stop::Place) => return Err("The sound file is damaged".to_owned()),
                Err(Stop::Failed(reason)) => return Err(reason),
            };
            if samples.is_empty() {
                continue;
            }
            if self.unplaced {
                let seconds = self.held.unwrap_or(seconds);
                let place = (seconds - self.origin).max(0.) * f64::from(rate);
                let mut frame = if self.from_start {
                    0
                } else {
                    place.round() as usize
                };
                // Packets of one length start at its multiples. The rounding of the first packet's time, of this
                // one's and of the codec's delay in them adds up to a millisecond and a half.
                let length = samples.len() / channels.max(1);
                let multiple = (place / length as f64).round() * length as f64;
                if self.rounded && (multiple - place).abs() <= f64::from(rate) * 0.0016 {
                    frame = multiple as usize;
                }
                self.placed.start(rate, frame);
                self.unplaced = false;
            }
            let from = self.placed.push(samples, channels);
            if !self.placed.mix.is_empty() {
                return Ok(Block::From(from));
            }
        }
    }
}

/// The samples held around the playhead.
#[derive(Debug, Default)]
pub(crate) struct Window {
    /// The place of the first sample held.
    pub(crate) start: usize,
    pub(crate) sound: crate::voice_player::Sound,
}

impl Window {
    fn end(&self) -> usize {
        self.start + self.sound.len()
    }
}

#[derive(Debug, Default)]
struct State {
    window: Window,
    /// Where the player is.
    want: usize,
    /// The decoder has to go to the window's start before it goes on.
    jump: bool,
    /// The sound ends with the window.
    at_end: bool,
    /// The length known so far, and whether anything but the decoding told it.
    len: usize,
    told: bool,
    failed: Option<String>,
    /// The decoder until the first sample is wanted, which starts its thread.
    idle: Option<Decoder>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    interrupt: Arc<Interrupt>,
}

/// A sound decoded while it plays. Its thread ends, and the file is let go of, when it is dropped.
pub(crate) struct Stream(Arc<Shared>);

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stream").finish_non_exhaustive()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.0.interrupt.stopped.store(true, Ordering::Release);
        // Under the lock, so the decoder is either before its check or waiting.
        if let Ok(mut state) = self.0.state.lock() {
            state.idle = None;
        }
        self.0.wake.notify_all();
    }
}

impl Stream {
    pub(crate) fn new(decoder: Decoder) -> Self {
        Self(Arc::new(Shared {
            interrupt: Arc::clone(&decoder.interrupt),
            state: Mutex::new(State {
                len: decoder.len.unwrap_or(0),
                told: decoder.len.is_some(),
                idle: Some(decoder),
                ..State::default()
            }),
            wake: Condvar::new(),
        }))
    }

    fn lock(&self) -> Option<MutexGuard<'_, State>> {
        self.0.state.lock().ok()
    }

    pub(crate) fn len(&self) -> usize {
        self.lock().map_or(0, |state| state.len)
    }

    /// The length is known, though not every sample is held.
    pub(crate) fn len_known(&self) -> bool {
        self.lock().is_none_or(|state| state.told || state.at_end)
    }

    /// Why the decoding stopped before the sound's end.
    pub(crate) fn failure(&self) -> Option<String> {
        self.lock().and_then(|state| state.failed.clone())
    }

    /// Whether `place` and the `ahead` samples after it (at most what is always kept ahead), as far as the sound goes,
    /// are held. When not, they are what is decoded next.
    pub(crate) fn ready(&self, place: usize, ahead: usize) -> bool {
        let ahead = ahead.min(AHEAD_LOW);
        let Some(mut state) = self.lock() else {
            return false;
        };
        let held = |state: &State| {
            place >= state.window.start && (state.at_end || place + ahead <= state.window.end())
        };
        if !held(&state) {
            self.want(&mut state, place);
        }
        held(&state)
    }

    /// Runs `read` on the window, for a player at `place`: the decoding follows it. `read` also gets whether nothing
    /// comes after the window: the sound ends there, or its decoding stopped.
    pub(crate) fn read<T>(&self, place: usize, read: impl FnOnce(&Window, bool) -> T) -> Option<T> {
        let mut state = self.lock()?;
        self.want(&mut state, place);
        Some(read(&state.window, state.at_end || state.failed.is_some()))
    }

    /// Lets a sound whose decoding stopped be tried again, from where it is wanted next.
    pub(crate) fn retry(&self) {
        if let Some(mut state) = self.lock()
            && state.failed.take().is_some()
        {
            state.jump = true;
        }
    }

    /// Runs `read` on the window without moving it.
    pub(crate) fn look<T>(&self, read: impl FnOnce(&Window) -> T) -> Option<T> {
        self.lock().map(|state| read(&state.window))
    }

    fn want(&self, state: &mut State, place: usize) {
        state.want = place;
        let end = state.window.end();
        let outside = place < state.window.start || (place > end + SKIP && !state.at_end);
        if outside {
            let start = place.saturating_sub(LEAD_IN);
            state.window.start = start;
            state.window.sound.clear();
            state.at_end = false;
            state.failed = None;
            // A thread not started yet has not read anything: it starts where it is wanted.
            state.jump = state.idle.is_none() || start > 0;
            self.0.interrupt.asked.fetch_add(1, Ordering::AcqRel);
        }
        if let Some(decoder) = state.idle.take() {
            let shared = Arc::clone(&self.0);
            let spawned = std::thread::Builder::new()
                .name("dc-voice-stream".into())
                .spawn(move || run(&shared, decoder));
            if spawned.is_err() {
                state.failed = Some("The decoder did not start".to_owned());
            }
        } else if outside || state.window.end() < place + AHEAD_LOW {
            self.0.wake.notify_all();
        }
    }
}

fn run(shared: &Shared, mut decoder: Decoder) {
    let mut filling = true;
    loop {
        let jump = {
            let Ok(mut state) = shared.state.lock() else {
                return;
            };
            loop {
                if shared.interrupt.stopped.load(Ordering::Acquire) {
                    return;
                }
                let asked = shared.interrupt.asked.load(Ordering::Acquire);
                shared.interrupt.serving.store(asked, Ordering::Release);
                if std::mem::take(&mut state.jump) {
                    filling = true;
                    break Some(state.window.start);
                }
                let ahead = state.window.end().saturating_sub(state.want);
                filling = ahead < if filling { AHEAD_HIGH } else { AHEAD_LOW };
                if filling && !state.at_end && state.failed.is_none() {
                    break None;
                }
                state = match shared.wake.wait(state) {
                    Ok(state) => state,
                    Err(_) => return,
                };
            }
        };
        let block = match jump {
            Some(place) => decoder.seek(place).and_then(|()| decoder.next()),
            None => decoder.next(),
        };
        let Ok(mut state) = shared.state.lock() else {
            return;
        };
        if shared.interrupt.raised() {
            // Another place is wanted (or none any more): what came is for the old one.
            state.jump = !shared.interrupt.stopped.load(Ordering::Acquire);
            continue;
        }
        match block {
            Ok(Block::From(from)) => state.push(from, &decoder.placed),
            Ok(Block::Last(from, end)) => {
                state.push(from, &decoder.placed);
                state.at_end = true;
                state.len = end;
            }
            Err(reason) => {
                warn!("streamed sound stopped: {reason}");
                state.failed = Some(reason);
            }
        }
    }
}

impl State {
    /// Adds the samples from the place `from` on, without those before the window's end, and lets go of what the
    /// player has left far behind.
    fn push(&mut self, from: usize, placed: &Placed) {
        let end = self.window.end();
        let skip = end.saturating_sub(from);
        if skip >= placed.mix.len() {
            return;
        }
        // The file has nothing for this stretch: silence, as long as it is short.
        let gap = from.saturating_sub(end).min(AHEAD_LOW);
        self.window.sound.reserve_to(BEHIND + RATE + AHEAD_HIGH + RATE);
        self.window.sound.extend_silence(gap);
        let side = placed.side.get(skip..).unwrap_or(&[]);
        self.window.sound.extend(&placed.mix[skip..], side);
        self.len = self.len.max(self.window.end());
        let behind = self.want.saturating_sub(self.window.start);
        if behind > BEHIND + RATE {
            self.window.start += self.window.sound.drop_front(behind - BEHIND);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::voice_player::{Clip, Engine};
    use std::time::{Duration, Instant};

    /// A file of which the first `held` bytes are in, and whose reads past them wait.
    #[derive(Clone)]
    pub(crate) struct File {
        bytes: Arc<Vec<u8>>,
        held: Arc<AtomicUsize>,
        seekable: bool,
        /// Reads past the bytes held fail instead of waiting.
        broken: Arc<AtomicBool>,
    }

    impl File {
        pub(crate) fn new(bytes: Vec<u8>) -> Self {
            Self {
                held: Arc::new(AtomicUsize::new(bytes.len())),
                bytes: Arc::new(bytes),
                seekable: true,
                broken: Arc::default(),
            }
        }

        pub(crate) fn clip(&self) -> Clip {
            Clip::streamed(Decoder::open(self.clone(), None).expect("opens"))
        }
    }

    pub(crate) struct FileReader {
        file: File,
        at: u64,
        cancel: Cancel,
    }

    impl Read for FileReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let at = self.at as usize;
            loop {
                let held = self.file.held.load(Ordering::Acquire);
                if at < held {
                    let count = buf.len().min(held - at);
                    buf[..count].copy_from_slice(&self.file.bytes[at..at + count]);
                    self.at += count as u64;
                    return Ok(count);
                }
                if at >= self.file.bytes.len() {
                    return Ok(0);
                }
                if self.file.broken.load(Ordering::Acquire) {
                    return Err(std::io::Error::other("the link broke"));
                }
                if (self.cancel)() {
                    return Err(std::io::Error::other("cancelled"));
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    impl Seek for FileReader {
        fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
            self.at = match to {
                std::io::SeekFrom::Start(at) => at,
                std::io::SeekFrom::Current(by) => self.at.saturating_add_signed(by),
                std::io::SeekFrom::End(by) => {
                    (self.file.bytes.len() as u64).saturating_add_signed(by)
                }
            };
            Ok(self.at)
        }
    }

    impl Media for File {
        type Reader = FileReader;

        fn reader(&self, cancel: Cancel) -> FileReader {
            FileReader {
                file: self.clone(),
                at: 0,
                cancel,
            }
        }

        fn size(&self) -> Option<u64> {
            Some(self.bytes.len() as u64)
        }

        fn seekable(&self) -> bool {
            self.seekable
        }

        fn has(&self, end: u64) -> bool {
            end <= self.held.load(Ordering::Acquire) as u64
        }
    }

    pub(crate) fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < end, "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A stereo WAV file: a rising tone on the left, a steady one on the right.
    pub(crate) fn wav(seconds: f64, rate: u32) -> Vec<u8> {
        let frames = (seconds * f64::from(rate)) as u32;
        let mut file = Vec::with_capacity(44 + frames as usize * 4);
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&(36 + frames * 4).to_le_bytes());
        file.extend_from_slice(b"WAVEfmt ");
        file.extend_from_slice(&16u32.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&2u16.to_le_bytes());
        file.extend_from_slice(&rate.to_le_bytes());
        file.extend_from_slice(&(rate * 4).to_le_bytes());
        file.extend_from_slice(&4u16.to_le_bytes());
        file.extend_from_slice(&16u16.to_le_bytes());
        file.extend_from_slice(b"data");
        file.extend_from_slice(&(frames * 4).to_le_bytes());
        for frame in 0..frames {
            let at = f64::from(frame) / f64::from(rate);
            for value in [(at * (900. + at)).sin(), (at * 2000.).sin()] {
                file.extend_from_slice(&((value * 9000.) as i16).to_le_bytes());
            }
        }
        file
    }

    /// The largest differences of mix and side between a whole decode and a streamed one, played through from its
    /// start and then from each of `places` (shares of its length), and how many samples were compared.
    fn differences(bytes: Vec<u8>, places: &[f64]) -> (f32, f32, usize) {
        let whole = Clip::from_file(bytes.clone()).expect("decodes whole");
        let clip = File::new(bytes).clip();
        let (mut mix, mut side, mut compared) = (0f32, 0f32, 0);
        let mut compare = |from: usize, to: usize| {
            clip.compare(&whole, from, to, |a, b| {
                mix = mix.max((a.0 - b.0).abs());
                side = side.max((a.1 - b.1).abs());
                compared += 1;
            });
        };
        let mut from = 0;
        while from < whole.len() {
            let to = (from + RATE).min(whole.len());
            until("the samples", || clip.ready(from as f64 / RATE as f64, 1.));
            compare(from, to);
            from = to;
        }
        assert_eq!(clip.len(), whole.len(), "the length at the end");
        for share in places {
            let from = (whole.len() as f64 * share) as usize;
            until("the sought samples", || clip.ready(from as f64 / RATE as f64, 2.));
            compare(from, (from + 2 * RATE).min(whole.len()));
        }
        (mix, side, compared)
    }

    fn repeated_mp3(times: usize) -> Vec<u8> {
        let file = include_bytes!("../../../tests/fixtures/voice_message_not_ogg.mp3");
        // Without the tags and the Xing frame in front, whose frame count is that of the short file.
        let xing = file
            .windows(4)
            .position(|bytes| bytes == b"Xing" || bytes == b"Info")
            .expect("a Xing frame");
        let next = file[xing..]
            .windows(2)
            .position(|bytes| bytes[0] == 0xff && bytes[1] & 0xe0 == 0xe0)
            .expect("the first frame");
        file[xing + next..].repeat(times)
    }

    #[test]
    fn a_streamed_sound_has_the_samples_of_the_whole_decode() {
        let fixtures: [(&str, Vec<u8>, f32); 9] = [
            ("wav", wav(40., 44_100), 1e-6),
            ("wav at 48 kHz", wav(25., 48_000), 1e-6),
            ("mp3", repeated_mp3(30), 1e-3),
            (
                "ogg opus",
                include_bytes!("../../../tests/fixtures/speech.ogg").to_vec(),
                1e-2,
            ),
            (
                "mp4 aac",
                include_bytes!("../../../tests/fixtures/av1_clip.mp4").to_vec(),
                1e-4,
            ),
            (
                "webm opus",
                include_bytes!("../../../tests/fixtures/av1_clip.webm").to_vec(),
                1e-2,
            ),
            (
                "mp4 he-aac",
                include_bytes!("../../../tests/fixtures/he_aac_v1.mp4").to_vec(),
                1e-2,
            ),
            (
                "mp4 he-aac v2",
                include_bytes!("../../../tests/fixtures/he_aac_v2.mp4").to_vec(),
                1e-2,
            ),
            (
                "mp4 aac at 22 kHz",
                include_bytes!("../../../tests/fixtures/aac_lc_22khz.mp4").to_vec(),
                1e-4,
            ),
        ];
        for (name, bytes, allowed) in fixtures {
            let (mix, side, compared) = differences(bytes, &[0.9, 0.1, 0.55, 0.]);
            println!("{name}: {compared} samples, mix {mix:e}, side {side:e}");
            assert!(compared > 0 && mix <= allowed && side <= allowed, "{name}");
        }
    }

    /// Frames of silence, `slow` of them at 32 kbit/s and then `fast` at 320 kbit/s, without a header that counts them.
    fn uneven_mp3(slow: usize, fast: usize) -> Vec<u8> {
        let frame = |bitrate: u8, length: usize| {
            let mut frame = vec![0; length];
            frame[..4].copy_from_slice(&[0xff, 0xfb, bitrate << 4, 0x00]);
            frame
        };
        let mut file = frame(1, 104).repeat(slow);
        file.extend(frame(14, 1044).repeat(fast));
        file
    }

    #[test]
    fn a_wrongly_estimated_length_is_put_right_at_the_end() {
        // Ten to one in size, so the length told by the first frames is far too long, and by the others too short.
        let mut reversed = uneven_mp3(0, 1500);
        reversed.extend(uneven_mp3(4000, 0));
        let exact = (5500. * 1152. * 48_000. / 44_100.) as usize;
        for file in [uneven_mp3(1500, 4000), reversed] {
            let clip = Arc::new(File::new(file).clip());
            let told = clip.seconds();
            assert!(clip.is_complete());
            assert!(clip.len().abs_diff(exact) > exact / 4, "{told} s is no wrong estimate");
            let engine = Engine::start(true);
            engine.play("a", Arc::clone(&clip), told * 0.98);
            if told > exact as f64 / 48_000. {
                until("the end", || engine.status().ended);
            } else {
                // It plays on past the length told, which grows with it.
                until("more", || clip.seconds() > told + 1.);
                engine.pause();
                let mut place = told;
                while clip.len() < exact {
                    until("the samples", || clip.ready(place, 1.));
                    place += 4.;
                }
                engine.play("a", Arc::clone(&clip), 0.);
            }
            assert_eq!(clip.len(), exact);
            // A seek alone would leave a sound that has ended paused.
            let play = engine.play("a", Arc::clone(&clip), exact as f64 / 48_000. - 0.2);
            until("the end", || {
                let status = engine.status();
                status.play_seq == play && status.ended
            });
            assert_eq!(clip.len(), exact);
            assert!((engine.status().position - exact as f64 / 48_000.).abs() < 1e-6);
            // Played again, it starts over.
            engine.play("a", Arc::clone(&clip), exact as f64 / 48_000.);
            until("the start", || engine.status().playing && engine.status().position > 0.05);
            assert!(engine.status().position < 5.);
        }
    }

    #[test]
    fn a_long_sound_keeps_its_length_and_only_the_samples_around_the_playhead() {
        // Eleven minutes, 63 MB at this rate.
        let file = File::new(wav(660., 24_000));
        let clip = Arc::new(file.clip());
        assert_eq!(clip.seconds(), 660.);
        let engine = Engine::start(true);
        engine.play("a", Arc::clone(&clip), 0.);
        until("the start", || engine.status().position > 0.1);
        engine.seek(655.);
        until("the place near the end", || engine.status().position > 655.1);
        engine.seek(300.);
        until("the place before it", || (300.05..310.).contains(&engine.status().position));
        let most = BEHIND + AHEAD_HIGH + 3 * RATE;
        for second in 300..400 {
            until("the samples", || clip.ready(f64::from(second), 1.));
            assert!(clip.with_mix(|_, mix| mix.len()).unwrap() <= most);
        }
        engine.seek(659.8);
        until("the end", || engine.status().ended);
        assert_eq!(engine.status().position, 660.);
    }

    #[test]
    fn a_sound_plays_before_its_file_is_in_and_waits_for_the_rest() {
        let file = File::new(wav(30., 48_000));
        file.held.store(48_000 * 4 * 2, Ordering::Release);
        let clip = Arc::new(file.clip());
        assert_eq!(clip.seconds(), 30.);
        let engine = Engine::start(true);
        engine.play("a", Arc::clone(&clip), 1.5);
        until("the start", || engine.status().position > 1.7);
        std::thread::sleep(Duration::from_millis(500));
        let waiting = engine.status();
        assert!(waiting.playing && !waiting.ended && waiting.position < 2.);
        file.held.store(file.bytes.len(), Ordering::Release);
        until("the rest", || engine.status().position > 2.1);
        // A clip let go of while it waits for bytes lets go of its file.
        file.held.store(48_000 * 4 * 2, Ordering::Release);
        engine.stop();
        drop(clip);
        until("the reader to end", || Arc::strong_count(&file.bytes) == 1);
    }

    #[test]
    fn a_broken_file_stops_the_sound_and_the_next_play_goes_on() {
        let file = File::new(wav(30., 48_000));
        file.held.store(48_000 * 4 * 2, Ordering::Release);
        file.broken.store(true, Ordering::Release);
        let clip = Arc::new(file.clip());
        let engine = Engine::start(true);
        engine.play("a", Arc::clone(&clip), 1.8);
        until("the failure", || engine.status().error.is_some());
        let stopped = engine.status();
        assert!(!stopped.playing && !stopped.ended, "{stopped:?}");
        assert!((1.8..2.1).contains(&stopped.position), "{stopped:?}");
        file.held.store(file.bytes.len(), Ordering::Release);
        engine.play("a", Arc::clone(&clip), stopped.position);
        until("the rest", || engine.status().position > 2.3);
        assert_eq!(engine.status().error, None);
    }

    #[test]
    fn a_file_read_forward_only_is_opened_again_to_go_back() {
        let mut file = File::new(wav(60., 48_000));
        file.seekable = false;
        let whole = Clip::from_file(file.bytes.to_vec()).unwrap();
        let clip = file.clip();
        for second in [50usize, 10, 30] {
            until("the samples", || clip.ready(second as f64, 1.));
            let from = second * RATE;
            clip.compare(&whole, from, from + RATE, |a, b| assert_eq!(a, b));
        }
    }

    #[test]
    fn what_is_not_a_sound_does_not_open() {
        for file in [Vec::new(), b"not audio at all".repeat(5000), wav(0., 48_000)] {
            assert!(Decoder::open(File::new(file), None).is_err());
        }
    }

    /// Compares every file of `GRAVECORD_STREAM_COMPARE_DIR`, up to ten minutes long.
    #[test]
    #[ignore = "requires a folder of sound files in GRAVECORD_STREAM_COMPARE_DIR"]
    fn local_files_stream_the_samples_of_the_whole_decode() {
        let dir = std::env::var("GRAVECORD_STREAM_COMPARE_DIR").expect("a folder");
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let (mix, side, compared) = differences(
                std::fs::read(entry.path()).unwrap(),
                &[0.93, 0.07, 0.5, 0.31, 0.77, 0.],
            );
            let name = entry.file_name();
            println!("{name:?}: {compared} samples, mix {mix:e}, side {side:e}");
        }
    }
}
