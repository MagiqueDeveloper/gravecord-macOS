//! The decoder of a sound track, and which AAC tracks need another one than Symphonia's.
//!
//! HE-AAC stores a sound at half its rate, with a little data beside it from which the upper half of the spectrum is
//! rebuilt (SBR), and in version 2 the second channel too (Parametric Stereo). Symphonia decodes the stored half and
//! skips that data, so such a track goes to the platform's decoder ([`dc_media::aac`]) where there is one.

use dc_media::aac::{Config, Decoder as Platform, Format};
use std::sync::Once;
use symphonia::core::{
    audio::{AsAudioBufferRef, AudioBuffer, AudioBufferRef, Channels, Signal, SignalSpec},
    codecs::{CODEC_TYPE_AAC, CodecParameters, Decoder, DecoderOptions},
    errors::{Result, decode_error},
    formats::Packet,
};
use tracing::warn;

/// The highest stored rate at which a track that does not announce SBR may still carry it, as other decoders assume.
const UNANNOUNCED_RATE: u32 = 24_000;

/// The decoder of a sound track.
pub(crate) enum TrackDecoder {
    Symphonia(Box<dyn Decoder>),
    /// An AAC track that has SBR or may have it, before its first packet: the packet tells.
    Undecided(Config, Option<Box<dyn Decoder>>),
    HeAac(Box<HeAac>),
}

impl TrackDecoder {
    pub(crate) fn open(params: &CodecParameters) -> std::result::Result<Self, &'static str> {
        let core = symphonia::default::get_codecs()
            .make(params, &DecoderOptions::default())
            .map_err(|_| "The sound file's codec is unavailable");
        match he_aac(params) {
            Some(config) => Ok(Self::Undecided(config, core.ok())),
            None => core.map(Self::Symphonia),
        }
    }

    /// The samples of a packet, or of the one before while the decoder holds one back: `None` for the first packet
    /// then, whose samples come with the next.
    pub(crate) fn decode(&mut self, packet: &Packet) -> Result<Option<AudioBufferRef<'_>>> {
        self.decode_with(packet, Platform::open)
    }

    fn decode_with(
        &mut self,
        packet: &Packet,
        platform: impl FnOnce(&Config, &[u8]) -> dc_media::Result<Platform>,
    ) -> Result<Option<AudioBufferRef<'_>>> {
        if let Self::Undecided(config, core) = self {
            match platform(config, &packet.data) {
                Ok(platform) if platform.format().rate > config.rate => {
                    *self = Self::HeAac(Box::new(HeAac {
                        doubled: config.channels == 1,
                        platform,
                        samples: Vec::new(),
                        buffer: AudioBuffer::unused(),
                    }));
                }
                opened => {
                    let readable = core
                        .as_mut()
                        .is_some_and(|core| core.decode(packet).is_ok());
                    // A damaged packet tells nothing: the next one is asked.
                    let Some(core) = core.take_if(|_| readable) else {
                        return decode_error("aac: damaged packet");
                    };
                    if let Err(error) = opened {
                        static TOLD: Once = Once::new();
                        TOLD.call_once(|| {
                            warn!("AAC with SBR plays without its upper half: {error}")
                        });
                    }
                    *self = Self::Symphonia(core);
                    return Ok(self.last_of_symphonia());
                }
            }
        }
        match self {
            Self::Symphonia(decoder) => decoder.decode(packet).map(Some),
            Self::HeAac(decoder) => decoder.decode(Some(&packet.data)),
            Self::Undecided(..) => decode_error("aac: undecided"),
        }
    }

    /// What Symphonia made of the packet it got last.
    fn last_of_symphonia(&self) -> Option<AudioBufferRef<'_>> {
        match self {
            Self::Symphonia(decoder) => Some(decoder.last_decoded()),
            _ => None,
        }
    }

    /// The samples held back after the last packet.
    pub(crate) fn finish(&mut self) -> Option<AudioBufferRef<'_>> {
        match self {
            Self::HeAac(decoder) => decoder.decode(None).ok().flatten(),
            _ => None,
        }
    }
}

/// The configuration of an AAC track that has SBR or may have it.
fn he_aac(params: &CodecParameters) -> Option<Config> {
    if params.codec != CODEC_TYPE_AAC {
        return None;
    }
    if let Some(specific) = params.extra_data.as_deref() {
        return config_of(specific);
    }
    // An ADTS file has a header on every packet instead of a configuration, and no way to announce SBR.
    let rate = params.sample_rate?;
    let channels = u32::try_from(params.channels?.count()).ok()?;
    let index = RATES.iter().position(|&known| known == rate)?;
    let specific = 2u16 << 11 | (index as u16) << 7 | (channels as u16) << 3;
    (rate <= UNANNOUNCED_RATE && channels <= 2).then(|| Config {
        specific: specific.to_be_bytes().to_vec(),
        rate,
        channels,
    })
}

const RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];
const OBJECT_LC: u32 = 2;
const OBJECT_SBR: u32 = 5;
const OBJECT_PS: u32 = 29;
/// Starts what the backward compatible announcement adds after the configuration.
const SYNC_EXTENSION: u32 = 0x2b7;

/// Reads an AudioSpecificConfig (ISO/IEC 14496-3, 1.6.2.1); `None` when it leaves no room for SBR.
fn config_of(specific: &[u8]) -> Option<Config> {
    let mut bits = Bits {
        bytes: specific,
        at: 0,
    };
    let object = bits.object()?;
    let rate = bits.rate()?;
    let channels = match bits.take(4)? {
        // The channels are described in the stream.
        0 => return None,
        7 => 8,
        channels => channels,
    };
    let config = Config {
        specific: specific.to_vec(),
        rate,
        channels,
    };
    match object {
        OBJECT_SBR | OBJECT_PS => return Some(config),
        OBJECT_LC => {}
        _ => return None,
    }
    // The frame length, the delay of a core coder when there is one, and the extension flag.
    bits.take(1)?;
    if bits.take(1)? == 1 {
        bits.take(14)?;
    }
    bits.take(1)?;
    while let Some(sync) = bits.peek(11) {
        if sync == SYNC_EXTENSION {
            bits.take(11)?;
            if bits.object()? == OBJECT_SBR {
                return (bits.take(1)? == 1).then_some(config);
            }
            break;
        }
        bits.take(1)?;
    }
    (rate <= UNANNOUNCED_RATE).then_some(config)
}

struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn peek(&self, count: usize) -> Option<u32> {
        (self.at..self.at + count).try_fold(0, |value, at| {
            let byte = self.bytes.get(at / 8)?;
            Some(value << 1 | u32::from(byte >> (7 - at % 8) & 1))
        })
    }

    fn take(&mut self, count: usize) -> Option<u32> {
        let value = self.peek(count)?;
        self.at += count;
        Some(value)
    }

    fn object(&mut self) -> Option<u32> {
        match self.take(5)? {
            31 => Some(32 + self.take(6)?),
            object => Some(object),
        }
    }

    fn rate(&mut self) -> Option<u32> {
        match self.take(4)? {
            15 => self.take(24),
            index => RATES.get(index as usize).copied(),
        }
    }
}

/// A track with SBR in the platform's decoder.
pub(crate) struct HeAac {
    platform: Platform,
    /// A track that stores one channel may turn out to be stereo only some packets in: it has two throughout.
    doubled: bool,
    samples: Vec<f32>,
    buffer: AudioBuffer<f32>,
}

impl HeAac {
    fn decode(&mut self, packet: Option<&[u8]>) -> Result<Option<AudioBufferRef<'_>>> {
        self.samples.clear();
        let decoded = match packet {
            Some(packet) => self.platform.decode(packet, &mut self.samples),
            None => self.platform.finish(&mut self.samples),
        };
        let Ok(Format { rate, channels }) = decoded else {
            return decode_error("aac: damaged packet");
        };
        if self.samples.is_empty() {
            return Ok(None);
        }
        let stored = channels.clamp(1, 26);
        let channels = if self.doubled { stored.max(2) } else { stored };
        let spec = SignalSpec::new(rate, Channels::from_bits_truncate((1 << channels) - 1));
        let frames = self.samples.len() / stored;
        if !self.buffer.is_unused() && *self.buffer.spec() != spec {
            return decode_error("aac: the format changed");
        }
        if self.buffer.capacity() < frames {
            self.buffer = AudioBuffer::new(frames as u64, spec);
        }
        self.buffer.clear();
        self.buffer.render_reserved(Some(frames));
        for channel in 0..channels {
            let samples = self
                .samples
                .iter()
                .skip(channel.min(stored - 1))
                .step_by(stored);
            for (to, &sample) in self.buffer.chan_mut(channel).iter_mut().zip(samples) {
                *to = sample;
            }
        }
        Ok(Some(self.buffer.as_audio_buffer_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound::{Decoded, decode_attachment};
    use symphonia::core::{audio::SampleBuffer, io::MediaSourceStream};

    // Six seconds each. On the left, a 14 kHz tone all along and a 1 kHz tone in bursts; on the right, a rising tone
    // up to 4 kHz.
    const V1: &[u8] = include_bytes!("../../../tests/fixtures/he_aac_v1.mp4");
    const V2: &[u8] = include_bytes!("../../../tests/fixtures/he_aac_v2.mp4");
    /// The same kind of sound, stored whole at 22.05 kHz.
    const LOW: &[u8] = include_bytes!("../../../tests/fixtures/aac_lc_22khz.mp4");
    const USUAL: &[u8] = include_bytes!("../../../tests/fixtures/av1_clip.mp4");
    const V1_CONFIG: [u8; 5] = [0x13, 0x90, 0x56, 0xe5, 0xa0];
    /// By how many samples an encoder and a decoder of each version delay the sound together.
    const DELAYS: [(&[u8], usize); 2] = [(V1, 5057), (V2, 7106)];

    fn track(file: &[u8]) -> (CodecParameters, Vec<Packet>) {
        let source = MediaSourceStream::new(
            Box::new(std::io::Cursor::new(file.to_vec())),
            Default::default(),
        );
        let mut format = symphonia::default::get_probe()
            .format(
                &Default::default(),
                source,
                &Default::default(),
                &Default::default(),
            )
            .expect("a sound file")
            .format;
        let (id, params) = format
            .tracks()
            .iter()
            .find(|track| track.codec_params.codec == CODEC_TYPE_AAC)
            .map(|track| (track.id, track.codec_params.clone()))
            .expect("an AAC track");
        let packets = std::iter::from_fn(|| format.next_packet().ok())
            .filter(|packet| packet.track_id() == id)
            .collect();
        (params, packets)
    }

    /// Linux need not have a decoder installed.
    fn no_platform_decoder() -> bool {
        let (params, packets) = track(V1);
        let config = he_aac(&params).expect("HE-AAC");
        let error = Platform::open(&config, &packets[0].data).err();
        if let Some(error) = &error {
            if cfg!(windows) {
                panic!("{error}");
            }
            eprintln!("skipped: {error}");
        }
        error.is_some()
    }

    fn interleaved(buffer: AudioBufferRef<'_>) -> Vec<f32> {
        let mut samples = SampleBuffer::new(buffer.capacity() as u64, *buffer.spec());
        samples.copy_interleaved_ref(buffer);
        samples.samples().to_vec()
    }

    fn symphonia_alone(params: &CodecParameters, packets: &[Packet]) -> Vec<f32> {
        let mut decoder = symphonia::default::get_codecs()
            .make(params, &DecoderOptions::default())
            .expect("a decoder");
        packets
            .iter()
            .flat_map(|packet| interleaved(decoder.decode(packet).expect("decodes")))
            .collect()
    }

    fn with_config(file: &[u8], config: [u8; 5]) -> Vec<u8> {
        let mut file = file.to_vec();
        let at = file
            .windows(5)
            .position(|bytes| bytes == V1_CONFIG)
            .expect("the configuration");
        file[at..at + 5].copy_from_slice(&config);
        file
    }

    fn channel(sound: &Decoded, channel: usize) -> Vec<f32> {
        sound
            .samples
            .chunks_exact(usize::from(sound.channels))
            .map(|frame| frame[channel])
            .collect()
    }

    /// The level of what lies above 11.5 kHz, in dB of full scale.
    fn upper_level(samples: &[f32], rate: u32) -> f64 {
        const SIZE: usize = 8192;
        let transform = realfft::RealFftPlanner::<f32>::new().plan_fft_forward(SIZE);
        let first = (11_500 * SIZE).div_ceil(rate as usize);
        let (mut power, mut blocks) = (0f64, 0);
        for block in samples.as_chunks::<SIZE>().0 {
            let mut windowed: Vec<f32> = block
                .iter()
                .enumerate()
                .map(|(n, sample)| {
                    let turn = n as f32 / SIZE as f32 * std::f32::consts::TAU;
                    sample * (1. - turn.cos()) * (2f32 / 3.).sqrt()
                })
                .collect();
            let mut spectrum = transform.make_output_vec();
            transform.process(&mut windowed, &mut spectrum).unwrap();
            let bins = spectrum.iter().skip(first);
            power += bins.map(|bin| f64::from(bin.norm_sqr())).sum::<f64>() * 2.;
            blocks += 1;
        }
        10. * (power / f64::from(blocks) / (SIZE * SIZE) as f64 + 1e-20).log10()
    }

    /// By how many samples the right channel's rising tone comes later than it was encoded, by the lag at which two
    /// seconds of the two are most alike.
    fn delay(right: &[f32]) -> usize {
        let tone = |frame: usize| {
            let at = frame as f64 / 44_100.;
            (std::f64::consts::TAU * (300. + 300. * at) * at).sin() as f32
        };
        let tone: Vec<(usize, f32)> = (154_350..242_550)
            .step_by(4)
            .map(|frame| (frame, tone(frame)))
            .collect();
        let likeness = |lag: usize| -> f32 {
            tone.iter()
                .map(|&(frame, sample)| sample * right[frame + lag])
                .sum()
        };
        let lags = (0..12_000).map(|lag| (lag, likeness(lag)));
        lags.max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |(lag, _)| lag)
    }

    #[test]
    fn he_aac_has_its_upper_half_both_channels_and_its_place() {
        if no_platform_decoder() {
            return;
        }
        for (file, expected) in DELAYS {
            let packets = track(file).1.len();
            let sound = decode_attachment(file.to_vec()).expect("decodes");
            assert_eq!((sound.rate, sound.channels), (44_100, 2));
            assert_eq!(sound.frames(), packets * 2048);
            let (left, right) = (channel(&sound, 0), channel(&sound, 1));
            let levels = [&left, &right].map(|samples| upper_level(samples, sound.rate));
            println!("above 11.5 kHz: {levels:.1?} dB");
            // The tone of 0.08 that was encoded is at -25 dB.
            assert!((-28. ..-22.).contains(&levels[0]), "{levels:?}");
            assert!(levels[1] < levels[0] - 30., "{levels:?}");
            let found = delay(&right);
            println!("delay {found} samples");
            assert!(
                found.abs_diff(expected) <= 4,
                "{found} instead of {expected}"
            );
        }
    }

    #[test]
    fn sbr_is_found_however_the_track_tells_of_it() {
        // Announced as version 1, as version 2, at 11.025 kHz and behind the configuration, and not announced.
        for (config, rate, channels) in [
            (&[0x2b, 0x92, 0x08, 0x00][..], 22_050, 2),
            (&[0xeb, 0x8a, 0x08, 0x00], 22_050, 1),
            (&[0x2d, 0x13, 0x88, 0x00], 11_025, 2),
            (&V1_CONFIG, 22_050, 2),
            (&[0x13, 0x90], 22_050, 2),
        ] {
            let found = config_of(config).map(|config| (config.rate, config.channels));
            assert_eq!(found, Some((rate, channels)), "{config:02x?}");
        }
        // LC at 44.1 kHz, LC at 22.05 kHz that says it has no SBR, no channels, and nothing at all.
        for config in [
            &[0x12, 0x10][..],
            &[0x13, 0x90, 0x56, 0xe5, 0x00],
            &[0x13, 0x80],
            &[],
        ] {
            assert_eq!(config_of(config), None, "{config:02x?}");
        }

        if no_platform_decoder() {
            return;
        }
        let expected = decode_attachment(V1.to_vec()).unwrap();
        for config in [[0x13, 0x90, 0, 0, 0], [0x2b, 0x92, 0x08, 0, 0]] {
            let sound = decode_attachment(with_config(V1, config)).unwrap();
            assert_eq!(sound.rate, 44_100, "{config:02x?}");
            assert!(same_sound(&sound.samples, &expected.samples), "{config:02x?}");
        }
    }

    /// The decoder of Windows does not round the same way each time on every machine: up to 0.00005 apart.
    fn same_sound(a: &[f32], b: &[f32]) -> bool {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3)
    }

    /// An ADTS file has only the headers of its packets, which know nothing of SBR.
    #[test]
    fn an_adts_file_has_its_upper_half_too() {
        if no_platform_decoder() {
            return;
        }
        let mut file = Vec::new();
        for packet in track(V1).1 {
            let length = packet.data.len() + 7;
            // LC, 22.05 kHz, two channels.
            file.extend_from_slice(&[0xff, 0xf1, 0x5c, 0x80 | (length >> 11) as u8]);
            file.extend_from_slice(&[(length >> 3) as u8, (length << 5) as u8 | 0x1f, 0xfc]);
            file.extend_from_slice(&packet.data);
        }
        let sound = decode_attachment(file).expect("decodes");
        let expected = decode_attachment(V1.to_vec()).unwrap();
        assert_eq!((sound.rate, sound.channels), (44_100, 2));
        assert!(same_sound(&sound.samples, &expected.samples));
    }

    #[test]
    fn plain_aac_stays_with_symphonia_bit_for_bit() {
        let (usual, _) = track(USUAL);
        assert!(matches!(
            TrackDecoder::open(&usual),
            Ok(TrackDecoder::Symphonia(_))
        ));
        for file in [LOW, USUAL] {
            let (params, packets) = track(file);
            let mut decoder = TrackDecoder::open(&params).unwrap();
            let mut samples = Vec::new();
            for packet in &packets {
                let decoded = decoder.decode(packet).expect("decodes");
                samples.extend(interleaved(decoded.expect("nothing is held back")));
            }
            assert!(decoder.finish().is_none());
            assert!(matches!(decoder, TrackDecoder::Symphonia(_)));
            assert_eq!(samples, symphonia_alone(&params, &packets));
        }
    }

    #[test]
    fn without_a_platform_decoder_symphonia_plays_the_stored_half() {
        let (params, packets) = track(V1);
        let mut decoder = TrackDecoder::open(&params).unwrap();
        let mut samples = Vec::new();
        for packet in &packets {
            let decoded =
                decoder.decode_with(packet, |_, _| Err(dc_media::Error::Unsupported("HE-AAC")));
            samples.extend(interleaved(decoded.unwrap().unwrap()));
        }
        assert_eq!(samples, symphonia_alone(&params, &packets));
    }

    /// A damaged packet moves nothing that comes after it.
    #[test]
    fn a_damaged_packet_keeps_the_rest_in_place() {
        if no_platform_decoder() {
            return;
        }
        let (params, mut packets) = track(V1);
        let decode = |packets: &[Packet]| {
            let mut decoder = TrackDecoder::open(&params).unwrap();
            let mut samples = Vec::new();
            for packet in packets {
                samples.extend(
                    decoder
                        .decode(packet)
                        .unwrap()
                        .map(interleaved)
                        .unwrap_or_default(),
                );
            }
            samples.extend(decoder.finish().map(interleaved).unwrap_or_default());
            samples
        };
        let whole = decode(&packets);
        for (at, byte) in packets[40].data.iter_mut().enumerate() {
            *byte = (at * 37) as u8;
        }
        let damaged = decode(&packets);
        assert_eq!(damaged.len(), whole.len());
        // Half a second later the two are the same again but for the noise SBR adds.
        let after = 52 * 2048 * 2;
        let apart = whole[after..].iter().zip(&damaged[after..]);
        let apart = apart.fold(0f32, |most, (a, b)| most.max((a - b).abs()));
        assert!(apart < 2e-2, "{apart}");
    }
}
