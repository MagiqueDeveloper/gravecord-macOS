//! Indexed audio for the clip editor. Saved clips already contain Opus
//! packets. Keep those and inexpensive seek points so each player and
//! waveform reader only needs its own current decoded packet.

use crate::audio::decode_track_mono;
use crate::buffer::PACKET_SAMPLES;
use dc_media::clip_opus::ClipOpusDecoder;
use std::sync::Arc;

/// A second of 20 ms packets. At 48 kHz this replaces 192,000 bytes of
/// mono PCM with one decoder state plus the original packets.
const INTERVAL: usize = 50;

#[derive(Clone)]
struct Cursor {
    decoder: ClipOpusDecoder,
    next: usize,
    position: usize,
    skip: usize,
}

impl Cursor {
    /// Keep packet durations and bad-packet substitution identical to
    /// decode_track_mono. A pre-skip may span any number of packets.
    fn advance(
        &mut self,
        bytes: &[u8],
        frame: &mut [f32; 2 * PACKET_SAMPLES],
    ) -> std::ops::Range<usize> {
        let count = self.decoder.decode(bytes, frame).unwrap_or_else(|| {
            frame.fill(0.);
            PACKET_SAMPLES
        });
        let skipped = self.skip.min(count);
        self.skip -= skipped;
        self.position += count - skipped;
        self.next += 1;
        skipped..count
    }
}

enum Source {
    Short(Vec<f32>),
    Indexed {
        stereo: bool,
        packets: Vec<Vec<u8>>,
        marks: Vec<Cursor>,
    },
}

/// One read-only timeline, shareable by the editor and its workers.
pub struct PreviewTrack {
    source: Source,
    len: usize,
}

impl PreviewTrack {
    /// Small sound effects can stay decoded. This also handles clips with
    /// no usable audio and the fallback if a decoder cannot be created.
    pub fn from_mono(pcm: Vec<f32>) -> Arc<Self> {
        Arc::new(Self {
            len: pcm.len(),
            source: Source::Short(pcm),
        })
    }

    /// Make an index in one sequential pass. The caller can drop the
    /// entire job when the user closes the editor or opens another file.
    pub fn build(
        channels: u8,
        pre_skip: u16,
        packets: Vec<Vec<u8>>,
        cancelled: impl Fn() -> bool,
    ) -> Option<Arc<Self>> {
        if cancelled() {
            return None;
        }
        if channels == 0 || packets.len() <= INTERVAL {
            return Some(Self::from_mono(decode_track_mono(
                channels, pre_skip, &packets,
            )));
        }
        let stereo = channels != 1;
        let Some(decoder) = ClipOpusDecoder::new(stereo) else {
            return Some(Self::from_mono(decode_track_mono(
                channels, pre_skip, &packets,
            )));
        };
        let mut cursor = Cursor {
            decoder,
            next: 0,
            position: 0,
            skip: usize::from(pre_skip),
        };
        let mut marks = Vec::with_capacity(packets.len().div_ceil(INTERVAL));
        let mut frame = [0.; 2 * PACKET_SAMPLES];
        for group in packets.chunks(INTERVAL) {
            if cancelled() {
                return None;
            }
            marks.push(cursor.clone());
            for packet in group {
                cursor.advance(packet, &mut frame);
            }
        }
        if cancelled() {
            return None;
        }
        if cursor.position == 0 {
            return Some(Self::from_mono(Vec::new()));
        }
        Some(Arc::new(Self {
            len: cursor.position,
            source: Source::Indexed {
                stereo,
                packets,
                marks,
            },
        }))
    }

    /// Indexed tracks are clamped while decoding. A single one can skip
    /// a separate peak scan when generating a waveform.
    pub fn is_indexed(&self) -> bool {
        matches!(&self.source, Source::Indexed { .. })
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    fn is_stereo(&self) -> bool {
        matches!(&self.source, Source::Indexed { stereo: true, .. })
    }
}

struct Reader {
    track: Arc<PreviewTrack>,
    cursor: Option<Cursor>,
    start: usize,
    mono: [f32; PACKET_SAMPLES],
    /// Half of what the left channel has over the right one, beside `mono`.
    side: [f32; PACKET_SAMPLES],
}

fn clean(s: f32) -> f32 {
    if s.is_finite() { s.clamp(-1., 1.) } else { 0. }
}

fn add(dst: &mut [f32], src: &[f32]) {
    for (value, sample) in dst.iter_mut().zip(src) {
        *value += *sample;
    }
}

impl Reader {
    fn new(track: Arc<PreviewTrack>) -> Self {
        Self {
            track,
            cursor: None,
            start: 0,
            mono: [0.; PACKET_SAMPLES],
            side: [0.; PACKET_SAMPLES],
        }
    }

    /// `side` is as long as `out`, or empty when only the mono mix is wanted.
    fn mix_into(&mut self, mut at: usize, out: &mut [f32], mut side: &mut [f32]) {
        let len = self.track.len.saturating_sub(at).min(out.len());
        if len == 0 {
            return;
        }
        let mut out = &mut out[..len];
        let (stereo, packets, marks) = match &self.track.source {
            Source::Short(samples) => {
                add(out, &samples[at..at + len]);
                return;
            }
            Source::Indexed {
                stereo,
                packets,
                marks,
            } => (*stereo, packets, marks),
        };
        // Sequential playback consumes the previous packet's tail and
        // continues without a search or another copy of the decoder.
        if self
            .cursor
            .as_ref()
            .is_none_or(|c| at < self.start || at > c.position)
        {
            let mark = &marks[marks.partition_point(|m| m.position <= at) - 1];
            if self
                .cursor
                .as_ref()
                .is_none_or(|c| at < self.start || mark.next > c.next)
            {
                self.start = mark.position;
                self.cursor = Some(mark.clone());
            }
        }
        let Some(cursor) = self.cursor.as_mut() else {
            return;
        };
        let mut frame = [0.; 2 * PACKET_SAMPLES];
        while !out.is_empty() {
            while cursor.position <= at {
                let Some(bytes) = packets.get(cursor.next) else {
                    return;
                };
                self.start = cursor.position;
                let range = cursor.advance(bytes, &mut frame);
                if cursor.position <= at {
                    continue;
                }
                let kept = &mut self.mono[..range.len()];
                if stereo {
                    let pairs = frame[range.start * 2..range.end * 2].as_chunks::<2>().0;
                    for (dst, &[left, right]) in kept.iter_mut().zip(pairs) {
                        *dst = (clean(left) + clean(right)) * 0.5;
                    }
                    for (dst, &[left, right]) in self.side.iter_mut().zip(pairs) {
                        *dst = (clean(left) - clean(right)) * 0.5;
                    }
                } else {
                    for (dst, &sample) in kept.iter_mut().zip(&frame[range]) {
                        *dst = clean(sample);
                    }
                }
            }
            let (now, rest) = out.split_at_mut(out.len().min(cursor.position - at));
            add(now, &self.mono[at - self.start..]);
            if stereo && !side.is_empty() {
                let (beside, rest) = side.split_at_mut(now.len());
                add(beside, &self.side[at - self.start..]);
                side = rest;
            }
            at += now.len();
            out = rest;
        }
    }
}

/// A separate cursor per selected track and consumer. Keep the original
/// order of additions. Playback clamps, the waveform normalizes instead.
pub struct PreviewMix {
    readers: Vec<Reader>,
    len: usize,
}

impl PreviewMix {
    pub fn new(tracks: Vec<Arc<PreviewTrack>>) -> Self {
        let len = tracks.iter().map(|t| t.len()).max().unwrap_or(0);
        Self {
            readers: tracks.into_iter().map(Reader::new).collect(),
            len,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Fill the requested interval, adding silence past each track's end.
    pub fn read(&mut self, start: usize, dst: &mut [f32]) {
        dst.fill(0.);
        for reader in &mut self.readers {
            reader.mix_into(start, dst, &mut []);
        }
    }

    /// Whether any track has two channels.
    pub fn is_stereo(&self) -> bool {
        self.readers.iter().any(|reader| reader.track.is_stereo())
    }

    /// Like [`Self::read`], with half of what the left channel has over the right one in `side`, which is as long as
    /// `dst`: the left channel is their sum, the right one their difference.
    pub fn read_stereo(&mut self, start: usize, dst: &mut [f32], side: &mut [f32]) {
        dst.fill(0.);
        side.fill(0.);
        for reader in &mut self.readers {
            reader.mix_into(start, dst, side);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::encode_stereo_packets;

    fn packets() -> Vec<Vec<u8>> {
        let pcm = (0..(INTERVAL * 4 + 3) * PACKET_SAMPLES)
            .flat_map(|i| {
                let t = i as f32 / 48_000.;
                [(t * 1441.).sin() * 0.4, (t * 2263.).cos() * 0.8]
            })
            .collect::<Vec<f32>>();
        encode_stereo_packets(&pcm).1
    }

    #[test]
    fn a_stereo_track_reads_back_as_its_two_channels() {
        let packets = packets();
        let both = crate::audio::decode_track_stereo(2, 312, &packets);
        let track = PreviewTrack::build(2, 312, packets, || false).unwrap();
        let mut mix = PreviewMix::new(vec![track]);
        assert!(mix.is_stereo());
        let (mut mono, mut side) = ([0.; 1237], [0.; 1237]);
        for at in [0, 1237, 60_000, 960, 48_311] {
            mix.read_stereo(at, &mut mono, &mut side);
            let pairs = both[at * 2..(at + mono.len()) * 2].as_chunks::<2>().0;
            for ((mono, side), [left, right]) in mono.iter().zip(&side).zip(pairs) {
                assert!((mono + side - left).abs() < 1e-6 && (mono - side - right).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn seek_reproduces_decoder_history_pre_skip_and_short_or_broken_packets() {
        let mut packets = packets();
        packets[14].clear();
        packets[45] = vec![0xff, 0xff, 0xff];
        packets[INTERVAL] = vec![0xf8, 0xff, 0xfe];
        packets[132] = vec![0xff];
        let boundary = PACKET_SAMPLES * INTERVAL;
        for (channels, skip) in [(1, 0), (2, 312), (2, 1_031), (1, u16::MAX)] {
            let pcm = decode_track_mono(channels, skip, &packets);
            let track = PreviewTrack::build(channels, skip, packets.clone(), || false).unwrap();
            assert_eq!(pcm.len(), track.len());
            assert!(matches!(track.source, Source::Indexed { .. }));
            let mut mix = PreviewMix::new(vec![track.clone()]);
            let mut other = PreviewMix::new(vec![track]);
            let mut at = 0;
            let mut block = [0.; 1237];
            while at < pcm.len() {
                let n = block.len().min(pcm.len() - at);
                mix.read(at, &mut block);
                assert_eq!(&block[..n], &pcm[at..at + n]);
                assert!(block[n..].iter().all(|&sample| sample == 0.));
                at += n;
            }
            for at in [
                1,
                boundary + 77,
                0,
                2 * boundary - 1,
                pcm.len() - 1,
                boundary - 312,
                960,
                961,
                100,
                pcm.len(),
                usize::MAX,
            ] {
                for reader in [&mut mix, &mut other] {
                    reader.read(at, &mut block);
                    for (i, sample) in block.iter().enumerate() {
                        let expected = pcm.get(at.saturating_add(i)).copied().unwrap_or(0.);
                        assert_eq!(*sample, expected);
                    }
                }
            }
        }
    }

    #[test]
    fn shared_tracks_mix_in_order_without_changing_the_waveform_or_tail() {
        let packets = packets();
        let raw = decode_track_mono(2, 312, &packets);
        let track = PreviewTrack::build(2, 312, packets, || false).unwrap();
        let short = PreviewTrack::from_mono(vec![0.875; 1500]);
        let mut mix = PreviewMix::new(vec![track.clone(), short, track]);
        assert_eq!(mix.len(), raw.len());
        let mut dst = [0.; 4096];
        for start in [0, 1101, 95_810, raw.len() - 13, 12] {
            mix.read(start, &mut dst);
            for (i, &actual) in dst.iter().enumerate() {
                let first = raw.get(start + i).copied().unwrap_or(0.);
                let second = if start + i < 1500 { 0.875 } else { 0. };
                assert_eq!(actual, first + second + first);
            }
        }
    }

    #[test]
    fn seek_across_shorter_opus_frames_uses_real_sample_offsets() {
        // 2.5, 5, 10, 20 ms silence, with a lost packet at each boundary.
        let packets = (0..4 * INTERVAL)
            .map(|n| {
                if n % INTERVAL == 0 {
                    Vec::new()
                } else {
                    vec![[0xe0, 0xe8, 0xf0, 0xf8][n % 4], 0xff, 0xfe]
                }
            })
            .collect::<Vec<_>>();
        let expected = decode_track_mono(1, 1800, &packets);
        assert!(expected.len() < packets.len() * PACKET_SAMPLES - 1800);
        let track = PreviewTrack::build(1, 1800, packets, || false).unwrap();
        assert_eq!(track.len(), expected.len());
        let mut mix = PreviewMix::new(vec![track]);
        let mut frame = [0.; 1117];
        for start in (0..expected.len()).rev().step_by(1239) {
            mix.read(start, &mut frame);
            let n = frame.len().min(expected.len() - start);
            assert_eq!(frame[..n], expected[start..start + n]);
            assert!(frame[n..].iter().all(|v| *v == 0.));
        }
    }

    #[test]
    fn close_cancels_long_audio_indexing_between_checkpoints() {
        let calls = std::cell::Cell::new(0);
        let track = PreviewTrack::build(1, 0, vec![vec![0xf8, 0xff, 0xfe]; INTERVAL * 10], || {
            calls.set(calls.get() + 1);
            calls.get() > 2
        });
        assert!(track.is_none());
        assert_eq!(calls.get(), 3);
    }

    #[test]
    fn empty_short_and_fully_skipped_tracks_have_no_phantom_samples() {
        for (channels, skip, packets) in [(0, 0, 70), (1, 0, 0), (2, u16::MAX, 55), (2, 312, 4)] {
            let encoded = vec![vec![0xf8, 0xff, 0xfe]; packets];
            let expected = decode_track_mono(channels, skip, &encoded);
            let track = PreviewTrack::build(channels, skip, encoded, || false).unwrap();
            assert_eq!(track.len(), expected.len());
            let mut mix = PreviewMix::new(vec![track]);
            assert_eq!(mix.is_empty(), expected.is_empty());
            let mut block = vec![42.; expected.len() + 10];
            mix.read(0, &mut block);
            assert_eq!(block[..expected.len()], expected);
            assert!(block[expected.len()..].iter().all(|s| *s == 0.));
        }
    }
}
