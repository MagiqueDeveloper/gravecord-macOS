//! Audio into the buffer: PCM at 48 kHz in, Opus packets of 20 ms out, each with the time its first sample was captured.
//!
//! The Go Live stream's own audio is already sent as stereo Opus at 128 kb/s (`stream_conn`); the buffer encodes the same
//! PCM the same way, once, so a clip's audio is what the viewers heard. The user's own voice is mono (the processed
//! microphone frames) at 64 kb/s.
use crate::buffer::{AudioPacket, PACKET_MS, PACKET_SAMPLES};
use opus2::{Application, Bitrate, Channels, Decoder, Encoder};

pub struct TrackEncoder {
    encoder: Encoder,
    channels: usize,
    pending: Vec<f32>,
    /// Where the next packet starts at the earliest: right after the previous one.
    next_start: u64,
}

impl TrackEncoder {
    pub fn new(channels: u8) -> Result<Self, opus2::Error> {
        let layout = if channels == 1 {
            Channels::Mono
        } else {
            Channels::Stereo
        };
        let mut encoder = Encoder::new(48_000, layout, Application::Audio)?;
        encoder.set_bitrate(Bitrate::Bits(if channels == 1 { 64_000 } else { 128_000 }))?;
        Ok(Self {
            encoder,
            channels: usize::from(channels),
            pending: Vec::new(),
            next_start: 0,
        })
    }

    pub fn channels(&self) -> u8 {
        self.channels as u8
    }

    /// The decoder's pre-skip for a stream from this encoder, in 48 kHz samples (`dOps` carries it).
    pub fn pre_skip(&mut self) -> u16 {
        self.encoder
            .get_lookahead()
            .ok()
            .and_then(|n| u16::try_from(n).ok())
            .unwrap_or(312)
    }

    /// Drops what is waiting, as when the source went quiet for good.
    pub fn reset(&mut self) {
        self.pending = Vec::new();
    }

    /// Adds interleaved samples that were captured up to `now_ms` and returns the packets they complete. A packet starts
    /// where its first sample was captured, but never before the end of the one ahead of it.
    pub fn push(&mut self, samples: &[f32], now_ms: u64) -> Vec<AudioPacket> {
        let frame = PACKET_SAMPLES * self.channels;
        let waiting_ms = (self.pending.len() + samples.len()) as u64 / self.channels as u64 / 48;
        let mut start = now_ms.saturating_sub(waiting_ms);
        self.pending.extend(samples.iter().map(|s| {
            if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        }));
        let mut out = Vec::new();
        let mut buffer = [0u8; 1275];
        while self.pending.len() >= frame {
            let Ok(length) = self
                .encoder
                .encode_float(&self.pending[..frame], &mut buffer)
            else {
                self.pending.clear();
                break;
            };
            self.pending.drain(..frame);
            start = start.max(self.next_start);
            out.push(AudioPacket {
                start_ms: start,
                data: buffer[..length].to_vec(),
            });
            start += PACKET_MS;
            self.next_start = start;
        }
        out
    }

    /// An Opus packet of silence for this layout.
    pub fn silence(channels: u8) -> Vec<u8> {
        let Ok(mut encoder) = Self::new(channels) else {
            return vec![0xF8, 0xFF, 0xFE];
        };
        let zeros = vec![0.0f32; PACKET_SAMPLES * usize::from(channels)];
        let mut buffer = [0u8; 1275];
        match encoder.encoder.encode_float(&zeros, &mut buffer) {
            Ok(length) => buffer[..length].to_vec(),
            Err(_) => vec![0xF8, 0xFF, 0xFE],
        }
    }
}

// Convert each Opus frame directly to its destination layout. The editor
// needs only mono; a full 120 s stereo staging buffer costs another 44 MiB.
fn decode_track<const OUT: usize>(channels: u8, pre_skip: u16, packets: &[Vec<u8>]) -> Vec<f32> {
    if packets.is_empty() || channels == 0 {
        return Vec::new();
    }
    let layout = if channels == 1 {
        Channels::Mono
    } else {
        Channels::Stereo
    };
    let ch = if channels == 1 { 1 } else { 2 };
    let Ok(mut decoder) = Decoder::new(48_000, layout) else {
        return Vec::new();
    };
    let mut skip = usize::from(pre_skip);
    let mut frame = vec![0.0f32; PACKET_SAMPLES * ch];
    let mut pcm = Vec::with_capacity((packets.len() * PACKET_SAMPLES).saturating_sub(skip) * OUT);
    let clean = |s: f32| {
        if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    };
    for packet in packets {
        let count = match decoder.decode_float(packet, &mut frame, false) {
            Ok(samples) => samples.min(PACKET_SAMPLES),
            Err(_) => {
                frame.fill(0.0);
                PACKET_SAMPLES
            }
        };
        let drop_len = skip.min(count);
        skip -= drop_len;
        let data = &frame[drop_len * ch..count * ch];
        if ch == OUT {
            pcm.extend(data.iter().copied().map(clean));
        } else if OUT == 1 {
            pcm.extend(
                data.as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&[l, r]| (clean(l) + clean(r)) * 0.5),
            );
        } else {
            pcm.extend(data.iter().copied().flat_map(|s| [clean(s); 2]));
        }
    }
    pcm
}

/// Decodes one MP4 Opus track to mono 48 kHz samples after stripping `pre_skip`.
pub fn decode_track_mono(channels: u8, pre_skip: u16, packets: &[Vec<u8>]) -> Vec<f32> {
    decode_track::<1>(channels, pre_skip, packets)
}

/// Decodes one MP4 Opus track to interleaved stereo 48 kHz samples after stripping `pre_skip`.
pub fn decode_track_stereo(channels: u8, pre_skip: u16, packets: &[Vec<u8>]) -> Vec<f32> {
    decode_track::<2>(channels, pre_skip, packets)
}

/// Encodes interleaved stereo 48 kHz PCM into 20 ms Opus packets and returns `(pre_skip, packets)`.
pub fn encode_stereo_packets(interleaved_stereo: &[f32]) -> (u16, Vec<Vec<u8>>) {
    if interleaved_stereo.is_empty() {
        return (0, Vec::new());
    }
    let Ok(mut encoder) = TrackEncoder::new(2) else {
        return (0, Vec::new());
    };
    let pre_skip = encoder.pre_skip();
    let frame_samples = PACKET_SAMPLES * 2;
    let mut padded = vec![0.0f32; frame_samples];
    let mut buffer = [0u8; 1275];
    let mut packets = Vec::with_capacity(interleaved_stereo.len().div_ceil(frame_samples));
    for chunk in interleaved_stereo.chunks(frame_samples) {
        let src = if chunk.len() == frame_samples && chunk.iter().all(|s| s.is_finite()) {
            chunk
        } else {
            padded.fill(0.0);
            for (dst, &s) in padded.iter_mut().zip(chunk.iter()) {
                *dst = if s.is_finite() {
                    s.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
            }
            &padded[..]
        };
        if let Ok(len) = encoder.encoder.encode_float(src, &mut buffer) {
            packets.push(buffer[..len].to_vec());
        }
    }
    (pre_skip, packets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_packets_come_out_with_capture_times() {
        let mut encoder = TrackEncoder::new(2).unwrap();
        // 50 ms of stereo audio arrives at t = 1000: two packets complete, 10 ms wait.
        let samples = vec![0.1f32; 2400 * 2];
        let packets = encoder.push(&samples, 1_000);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].start_ms, 950);
        assert_eq!(packets[1].start_ms, 970);
        // The next 10 ms finish the third.
        let more = encoder.push(&vec![0.1f32; 480 * 2], 1_010);
        assert_eq!(more.len(), 1);
        assert_eq!(more[0].start_ms, 990);
        assert!(!more[0].data.is_empty());
    }

    #[test]
    fn packets_never_overlap() {
        let mut encoder = TrackEncoder::new(1).unwrap();
        let first = encoder.push(&vec![0.0f32; 960], 100);
        // The next chunk is stamped earlier than the first packet ended: it follows on.
        let second = encoder.push(&vec![0.0f32; 960], 105);
        assert_eq!(first[0].start_ms, 80);
        assert_eq!(second[0].start_ms, 100);
    }

    #[test]
    fn direct_downmix_matches_whole_track_including_pre_skip() {
        let samples: Vec<f32> = (0..8 * PACKET_SAMPLES)
            .map(|i| (i as f32 * 0.032).sin() * 0.5)
            .collect();
        let (_, packets) = encode_stereo_packets(&samples);
        assert_eq!(packets.len(), 4);
        let stereo = decode_track_stereo(2, 0, &packets);
        let first = decode_track_mono(1, 0, &packets);
        for skip in [0, 312, 960, 1009, 4096] {
            let expected: Vec<f32> = stereo
                .as_chunks::<2>()
                .0
                .iter()
                .skip(usize::from(skip))
                .map(|s| (s[0] + s[1]) * 0.5)
                .collect();
            assert_eq!(decode_track_mono(2, skip, &packets), expected);
            let mono = decode_track_stereo(1, skip, &packets);
            assert!(mono.as_chunks::<2>().0.iter().all(|s| s[0] == s[1]));
            assert_eq!(
                mono.len(),
                2 * first.len().saturating_sub(usize::from(skip))
            );
        }
    }

    #[test]
    fn silence_is_a_valid_small_packet() {
        let packet = TrackEncoder::silence(2);
        assert!(!packet.is_empty() && packet.len() < 200);
    }
}
