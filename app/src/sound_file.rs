//! Sounds decoded while they play from a file that may still be arriving: an audio attachment's, and the sound of a
//! video too long to be held decoded. Both read their file through its [`Source`], as the pictures of a video do.

use crate::media_file::MAX_FILE_BYTES;
use crate::video_container::{Fmp4Stream, FragmentSamples, Scan, trak_samples};
use crate::video_source::{self, ReadError, Reader, Source};
use dc_voice::stream::{Cancel, Decoder, Media, TrackPackets};
use dc_voice::voice_player::Clip;
use std::sync::Arc;

/// An audio file up to this size and length is decoded whole, as a voice message is. A longer or larger one is decoded
/// while it plays, which takes 5 MB whatever its length: as much as a quarter of a minute decoded whole.
const WHOLE_BYTES: usize = 1024 * 1024;
const WHOLE_SECONDS: f64 = 15.;
/// Of a file larger than this only what tells its length is fetched until it is played.
const HELD_BACK_OVER: usize = 8 * 1024 * 1024;

/// A file as the decoder of its sound reads it.
struct SoundFile {
    source: Arc<Source>,
    /// The file is fetched for its sound alone: the fetch goes where the sound is read, and ends with it.
    own: bool,
    /// Until the whole file is in it is read from its start on: a WebM's list of places to seek to is at its end.
    in_order: bool,
}

impl Drop for SoundFile {
    fn drop(&mut self) {
        if self.own {
            self.source.close();
        }
    }
}

impl Media for SoundFile {
    type Reader = Reader;

    fn reader(&self, cancel: Cancel) -> Reader {
        let reader = Reader::new(Arc::clone(&self.source), cancel);
        if self.own { reader.leading() } else { reader }
    }

    fn size(&self) -> Option<u64> {
        if self.in_order && self.source.file().is_none() {
            return None;
        }
        self.source.demux_len().map(|len| len as u64)
    }

    fn has(&self, end: u64) -> bool {
        self.source.has_front(end as usize)
    }
}

/// Fetches the audio file at `url` into `source`, a new one, and opens it as soon as its first bytes tell what it is.
pub(crate) fn open_attachment(url: &str, source: &Arc<Source>) -> Result<Clip, String> {
    let file = SoundFile {
        source: Arc::clone(source),
        own: true,
        in_order: false,
    };
    // Capture runs read local files, and a recording run keeps the answer.
    if url.starts_with("file:") || dc_proto::replay::recording() {
        source.fill(crate::ui::fetch_sound(url)?);
    } else {
        video_source::fetch(url, source, MAX_FILE_BYTES)?;
    }
    let failed = |error: ReadError| match error {
        ReadError::Cancelled => "cancelled".to_owned(),
        ReadError::Failed(reason) => reason,
    };
    let size = source.size_when_known(&|| false).map_err(failed)?;
    if size.is_none() {
        // Without its size, only the whole file tells how long the sound is.
        source.file_when_in(&|| false).map_err(failed)?;
    }
    let decoder = Decoder::open(file, None)?;
    if size.is_none_or(|size| size <= WHOLE_BYTES)
        && decoder.seconds().is_some_and(|seconds| seconds <= WHOLE_SECONDS)
    {
        let whole = source.file_when_in(&|| false).map_err(failed)?;
        if whole.len() <= WHOLE_BYTES {
            return Clip::from_shared_file(whole).map_err(str::to_owned);
        }
    }
    if size.is_some_and(|size| size > HELD_BACK_OVER) {
        source.hold_back();
    }
    Ok(Clip::streamed(decoder))
}

/// The sound `track` (or the first one) of a video whose file `source` is, decoded while it plays. `in_order` for a
/// WebM.
pub(crate) fn open_video_sound(
    source: &Arc<Source>,
    track: Option<u32>,
    in_order: bool,
) -> Result<Clip, String> {
    let file = SoundFile {
        source: Arc::clone(source),
        own: false,
        in_order,
    };
    Decoder::open(file, track).map(Clip::streamed)
}

/// The sound of a fragmented MP4 whose `ftyp` and `moov` are `header`, at the `trak` index `track`, decoded while it
/// plays from the fragments as they arrive. `seconds` is its length when known.
pub(crate) fn open_fragments(
    source: &Arc<Source>,
    header: Vec<u8>,
    track: u32,
    seconds: Option<f64>,
) -> Result<Clip, String> {
    let stream = Fmp4Stream::for_trak(&header, source.total(), track as usize)
        .ok_or("no fragmented sound track")?;
    let packets = Fragments {
        source: Arc::clone(source),
        stream,
        located: Vec::new(),
        next: 0,
        all: false,
    };
    Decoder::of_mp4_track(header, track, seconds, packets).map(Clip::streamed)
}

/// The sound at the `trak` index `track` of an MP4 without fragments, decoded while it plays from the packets its index
/// lists. `head` is the file's `ftyp` and `moov`. Nothing but those packets is read, so a video sought before its
/// start is in has its sound there.
pub(crate) fn open_indexed(source: &Arc<Source>, head: Vec<u8>, track: u32) -> Result<Clip, String> {
    let samples = trak_samples(&head, source.total().unwrap_or(usize::MAX), track as usize)
        // Uncompressed sound is listed frame by frame; the demuxer reads those many at once.
        .filter(|samples| {
            samples.times.first().is_some_and(|first| first.duration_100ns >= 10_000)
        })
        .ok_or("no indexed sound track")?;
    let mut packets = Vec::with_capacity(samples.times.len());
    for (&(offset, len), time) in samples.located.iter().zip(&samples.times) {
        FragmentSamples::push(&mut packets, offset, len, time.pts_100ns, 0, true);
    }
    if packets.len() != samples.times.len() {
        return Err("an index past 4 GB".to_owned());
    }
    let packets = Indexed {
        source: Arc::clone(source),
        located: packets,
        next: 0,
    };
    let seconds = samples.length_100ns as f64 / 1e7;
    Decoder::of_mp4_track(head, track, Some(seconds), packets).map(Clip::streamed)
}

/// The `ftyp` and `moov` boxes of the MP4 `file`, without its media data.
pub(crate) fn mp4_head(file: &[u8]) -> Option<Vec<u8>> {
    let tops = video_source::top_boxes(file, 0, Some(file.len()));
    let part = |kind: &[u8; 4]| {
        let top = tops.iter().find(|top| &top.kind == kind)?;
        file.get(top.offset..top.offset.checked_add(top.len?)?)
    };
    Some([part(b"ftyp")?, part(b"moov")?].concat())
}

/// Where a sound packet lies in the file and when it plays.
#[derive(Clone, Copy)]
struct Located {
    offset: u32,
    len: u32,
    pts_100ns: i64,
}

impl FragmentSamples for Vec<Located> {
    fn count(&self) -> usize {
        self.len()
    }

    fn push(&mut self, offset: usize, size: usize, pts_100ns: i64, _: i64, _: bool) {
        // A file is far smaller than 4 GB ([`MAX_FILE_BYTES`]).
        if let (Ok(offset), Ok(len)) = (u32::try_from(offset), u32::try_from(size)) {
            self.push(Located {
                offset,
                len,
                pts_100ns,
            });
        }
    }
}

/// Reads the packet at `at` once it is in, looking at `cancel` while it is not.
fn read_packet(
    source: &Source,
    at: Located,
    cancel: &dyn Fn() -> bool,
) -> std::io::Result<(Vec<u8>, f64)> {
    let data = source
        .read(at.offset as usize, at.len as usize, cancel, <[u8]>::to_vec)
        .map_err(video_source::read_error)?;
    Ok((data, at.pts_100ns as f64 / 1e7))
}

/// The place in `located` of the last packet that plays at `seconds` or before.
fn packet_at(located: &[Located], seconds: f64) -> usize {
    let target = (seconds * 1e7) as i64;
    located
        .partition_point(|packet| packet.pts_100ns <= target)
        .saturating_sub(1)
}

/// The sound packets of an MP4 whose index lists them all.
struct Indexed {
    source: Arc<Source>,
    located: Vec<Located>,
    next: usize,
}

impl TrackPackets for Indexed {
    fn first_time(&self) -> Option<f64> {
        self.located.first().map(|first| first.pts_100ns as f64 / 1e7)
    }

    fn next(&mut self, cancel: &Cancel) -> std::io::Result<Option<(Vec<u8>, f64)>> {
        let Some(&at) = self.located.get(self.next) else {
            return Ok(None);
        };
        // The download goes where the pictures are read. A seek starts it at a keyframe, and the sound that leads up to
        // the place sought lies before that.
        let waiting = || {
            self.source.go_back_for(at.offset as usize, at.len as usize);
            cancel()
        };
        let packet = read_packet(&self.source, at, &waiting)?;
        self.next += 1;
        Ok(Some(packet))
    }

    fn seek(&mut self, seconds: f64, _: &Cancel) -> std::io::Result<()> {
        self.next = packet_at(&self.located, seconds);
        Ok(())
    }
}

/// The sound packets of a fragmented MP4: each fragment's are found once its `moof` is in, and read where they lie.
struct Fragments {
    source: Arc<Source>,
    stream: Fmp4Stream,
    located: Vec<Located>,
    next: usize,
    /// Every fragment was gone through.
    all: bool,
}

impl Fragments {
    /// Finds the packets of more fragments, waiting for them to arrive.
    fn scan(&mut self, cancel: &Cancel) -> std::io::Result<()> {
        let known = self.located.len();
        let (stream, located) = (&mut self.stream, &mut self.located);
        let scanned = self.source.scan_front(&**cancel, |front, done| {
            match stream.scan(located, front) {
                Scan::CaughtUp if done => Some(Scan::Finished),
                Scan::CaughtUp => (located.len() > known).then_some(Scan::CaughtUp),
                other => Some(other),
            }
        });
        match scanned.map_err(video_source::read_error)? {
            Scan::Finished => self.all = true,
            Scan::Whole => return Err(std::io::Error::other("fragments that cannot be followed")),
            Scan::More | Scan::CaughtUp => {}
        }
        Ok(())
    }
}

impl TrackPackets for Fragments {
    fn next(&mut self, cancel: &Cancel) -> std::io::Result<Option<(Vec<u8>, f64)>> {
        loop {
            if let Some(&at) = self.located.get(self.next) {
                let packet = read_packet(&self.source, at, &**cancel)?;
                self.next += 1;
                return Ok(Some(packet));
            }
            if self.all {
                return Ok(None);
            }
            self.scan(cancel)?;
        }
    }

    fn seek(&mut self, seconds: f64, cancel: &Cancel) -> std::io::Result<()> {
        let target = (seconds * 1e7) as i64;
        while !self.all && self.located.last().is_none_or(|last| last.pts_100ns <= target) {
            self.scan(cancel)?;
        }
        self.next = packet_at(&self.located, seconds);
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::media_file::FileBytes;
    use crate::video_source::tests::serve;
    use dc_voice::voice_player::Engine;
    use std::time::{Duration, Instant};

    /// Fifteen minutes in 28.8 MB.
    const LONG_SECONDS: usize = 900;
    const LONG_RATE: usize = 8_000;

    /// A stereo WAV file whose level tells which second it is.
    pub(crate) fn stepped_wav(seconds: usize, rate: usize) -> Vec<u8> {
        let size = (seconds * rate * 4) as u32;
        let mut file = Vec::with_capacity(44 + size as usize);
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&(36 + size).to_le_bytes());
        file.extend_from_slice(b"WAVEfmt ");
        file.extend_from_slice(&16u32.to_le_bytes());
        file.extend_from_slice(&1u16.to_le_bytes());
        file.extend_from_slice(&2u16.to_le_bytes());
        file.extend_from_slice(&(rate as u32).to_le_bytes());
        file.extend_from_slice(&(rate as u32 * 4).to_le_bytes());
        file.extend_from_slice(&4u16.to_le_bytes());
        file.extend_from_slice(&16u16.to_le_bytes());
        file.extend_from_slice(b"data");
        file.extend_from_slice(&size.to_le_bytes());
        for second in 0..seconds {
            let level = (level_of(second) * 32_768.) as i16;
            for _ in 0..rate * 2 {
                file.extend_from_slice(&level.to_le_bytes());
            }
        }
        file
    }

    fn level_of(second: usize) -> f32 {
        (second % 64) as f32 / 128.
    }

    pub(crate) fn until(what: &str, mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < end, "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The decoded sample in the middle of `second`.
    fn heard(clip: &Clip, second: usize) -> f32 {
        let at = second as f64 + 0.5;
        until("the sound", || clip.ready(at, 0.1));
        clip.with_mix(|start, mix| mix[(at * 48_000.) as usize - start]).unwrap()
    }

    fn gone(path: &std::path::Path) {
        until("the file to go", || !path.exists());
    }

    #[test]
    fn audio_over_25_mb_and_ten_minutes_plays_to_its_end_from_any_server() {
        let file = stepped_wav(LONG_SECONDS, LONG_RATE);
        assert!(file.len() > 25 * 1024 * 1024);
        let size = file.len();
        // One that serves ranges, one that does not, and links that break on the way.
        for (status, first) in [(206, usize::MAX), (200, usize::MAX), (206, 9_000_000), (200, 9_000_000)] {
            let (url, _) = serve(file.clone(), move |number, _| {
                (status, "a", if number == 0 { first } else { usize::MAX })
            });
            let source = Source::pending();
            let clip = Arc::new(open_attachment(&url, &source).unwrap());
            assert!(clip.is_streamed());
            assert_eq!(clip.seconds(), LONG_SECONDS as f64);
            source.want();
            for second in [0, 601, LONG_SECONDS - 3, 17] {
                assert!((heard(&clip, second) - level_of(second)).abs() < 0.001, "{second}");
            }
            let engine = Engine::start(true);
            engine.play("audio:long", clip.clone(), LONG_SECONDS as f64 - 1.);
            until("the end", || engine.status().ended);
            let status = engine.status();
            assert_eq!(status.error, None);
            assert!((status.position - LONG_SECONDS as f64).abs() < 0.01, "{status:?}");
            // Replay from the start.
            engine.play("audio:long", clip.clone(), 0.);
            until("the replay", || engine.status().playing && engine.status().position > 0.1);
            engine.stop();
            let Ok(FileBytes::Disk(whole, len)) = source.file_when_in(&|| false) else {
                panic!("a file this large is on disk");
            };
            assert_eq!(len, size);
            let path = whole.path.clone();
            drop((whole, clip, source, engine));
            gone(&path);
        }
    }

    #[test]
    fn the_first_sound_comes_before_the_file_is_in_and_letting_go_ends_the_download() {
        let file = stepped_wav(LONG_SECONDS, LONG_RATE);
        // Every answer after the first brings nothing, so the download never ends.
        let (url, _) = serve(file, |number, _| (206, "a", if number == 0 { 5_000_000 } else { 0 }));
        let source = Source::pending();
        // Before it opens: a file held back goes on with a second request, which brings nothing here.
        source.want();
        let clip = Arc::new(open_attachment(&url, &source).unwrap());
        let engine = Engine::start(true);
        engine.play("audio:arriving", clip.clone(), 1.);
        until("the first sound", || engine.status().position > 1.2);
        assert!(source.file().is_none());
        drop((clip, engine));
        let watched = Arc::downgrade(&source);
        drop(source);
        until("the source to go", || watched.strong_count() == 0);
    }

    #[test]
    fn a_large_file_is_fetched_only_as_far_as_its_length_until_it_is_played() {
        let file = stepped_wav(LONG_SECONDS, LONG_RATE);
        let size = file.len();
        let (url, _) = serve(file, |number, _| {
            if number > 0 {
                std::thread::sleep(Duration::from_millis(500));
            }
            (206, "a", if number == 0 { 2_000_000 } else { usize::MAX })
        });
        let source = Source::pending();
        let clip = open_attachment(&url, &source).unwrap();
        assert_eq!(clip.seconds(), LONG_SECONDS as f64);
        until("the download to rest", || !source.is_arriving());
        std::thread::sleep(Duration::from_secs(1));
        let held: usize = source.downloaded_ranges().iter().map(|(from, to)| to - from).sum();
        assert!(held <= 2_000_000, "{held} bytes");
        source.want();
        assert!(source.is_arriving());
        assert_eq!(source.file_when_in(&|| false).unwrap().len(), size);
    }

    #[test]
    fn a_short_file_is_decoded_whole_and_its_source_let_go() {
        let (url, _) = serve(stepped_wav(12, LONG_RATE), |_, _| (206, "a", usize::MAX));
        let source = Source::pending();
        let clip = open_attachment(&url, &source).unwrap();
        assert!(!clip.is_streamed());
        assert_eq!(clip.seconds(), 12.);
        assert_eq!(Arc::strong_count(&source), 1);
    }

    #[test]
    fn a_file_that_cannot_be_played_says_why() {
        let open = |file: Vec<u8>, status: u16| {
            let (url, _) = serve(file, move |_, _| (status, "a", usize::MAX));
            match open_attachment(&url, &Source::pending()) {
                Err(reason) => reason,
                Ok(clip) => panic!("{} s of sound", clip.seconds()),
            }
        };
        assert!(!open(vec![7; 3_000_000], 206).is_empty());
        assert!(!open(vec![7; 100], 206).is_empty());
        assert!(!open(vec![7; 100], 404).is_empty());
    }
}
