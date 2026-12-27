//! Microphone processing on the audio worker, never in device callbacks: echo cancellation, then the room's echo
//! (gravecord's Reduce Room Echo, `dereverb.rs`), then noise suppression.
//!
//! The official client's Voice & Video settings choose `setEchoCancellation` and, in Noise Suppression, `KRISP`
//! (`setNoiseCancellation`), `STANDARD` (`setNoiseSuppression`) or `NONE` (module 158935). Krisp's SDK only runs in an
//! application Discord signed (`discord_krisp.node`), so under that choice the DPDFNet2 network runs here
//! (`dc-denoise`). Standard is WebRTC's noise suppressor and echo cancellation is WebRTC's AEC3, both through Sonora, a
//! pure Rust port of WebRTC's audio processing (BSD-3-Clause).
//!
//! The Sonora part is adapted from Serein `crates/discord-voice/src/audio/echo.rs` (`Echo::new`, `configure`,
//! `render`, `capture`), MIT OR Apache-2.0: 10 ms blocks, the speakers' frames as the echo reference, a zero stream
//! delay.
use std::sync::{
    atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use dc_denoise::Denoiser;
use sonora::{
    AudioProcessing, Config, StreamConfig,
    config::{
        AdaptiveDigital, EchoCanceller, FixedDigital, GainController2, NoiseSuppression,
        NoiseSuppressionLevel,
    },
};
use tracing::{debug, warn};

use crate::Frame;

/// 10 ms at 48 kHz: WebRTC's block, and the network's hop.
const BLOCK: usize = 480;

/// The Noise Suppression choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suppression {
    /// `KRISP` in the official client; DPDFNet here, and named so.
    Dpdfnet,
    /// `STANDARD`: WebRTC's noise suppressor.
    Standard,
    /// `NONE`.
    None,
}

impl Suppression {
    fn to_u8(self) -> u8 {
        match self {
            Suppression::Dpdfnet => 0,
            Suppression::Standard => 1,
            Suppression::None => 2,
        }
    }
    fn from_u8(value: u8) -> Self {
        match value {
            0 => Suppression::Dpdfnet,
            1 => Suppression::Standard,
            _ => Suppression::None,
        }
    }
}

/// The two Voice & Video choices the worker reads before every frame.
pub struct ProcessingPrefs {
    suppression: AtomicU8,
    echo: AtomicBool,
    room_echo: AtomicBool,
    /// `automaticGainControl`.
    agc: AtomicBool,
    /// `mode`: push to talk rather than voice activity.
    push_to_talk: AtomicBool,
    /// The push to talk keybind is down.
    push_to_talk_held: AtomicBool,
    /// `modeOptions.delay`, ms.
    push_to_talk_delay: AtomicU32,
    /// `modeOptions.threshold`, dB, as f32 bits.
    threshold: AtomicU32,
    /// `modeOptions.autoThreshold`.
    auto_threshold: AtomicBool,
    /// `modeOptions.vadUseKrisp`: Advanced Voice Activity.
    advanced_voice_activity: AtomicBool,
    /// What the gate last measured, for the meters: the level in dB as f32 bits, and whether it is open.
    level: AtomicU32,
    voice: AtomicBool,
}

impl Default for ProcessingPrefs {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessingPrefs {
    /// The official defaults: Krisp and echo cancellation on.
    pub const fn new() -> Self {
        Self {
            suppression: AtomicU8::new(0),
            echo: AtomicBool::new(true),
            room_echo: AtomicBool::new(false),
            agc: AtomicBool::new(true),
            push_to_talk: AtomicBool::new(false),
            push_to_talk_held: AtomicBool::new(false),
            push_to_talk_delay: AtomicU32::new(20),
            // -60.0f32: the official default threshold.
            threshold: AtomicU32::new(0xC270_0000),
            auto_threshold: AtomicBool::new(true),
            advanced_voice_activity: AtomicBool::new(true),
            // -100.0f32: the meters' floor.
            level: AtomicU32::new(0xC2C8_0000),
            voice: AtomicBool::new(false),
        }
    }
    pub fn suppression(&self) -> Suppression {
        Suppression::from_u8(self.suppression.load(Ordering::Acquire))
    }
    pub fn set_suppression(&self, suppression: Suppression) {
        self.suppression
            .store(suppression.to_u8(), Ordering::Release);
    }
    pub fn echo_cancellation(&self) -> bool {
        self.echo.load(Ordering::Acquire)
    }
    pub fn set_echo_cancellation(&self, on: bool) {
        self.echo.store(on, Ordering::Release);
    }
    /// gravecord's Reduce Room Echo, off unless turned on.
    pub fn room_echo(&self) -> bool {
        self.room_echo.load(Ordering::Acquire)
    }
    pub fn set_room_echo(&self, on: bool) {
        self.room_echo.store(on, Ordering::Release);
    }
    pub fn automatic_gain_control(&self) -> bool {
        self.agc.load(Ordering::Acquire)
    }
    pub fn set_automatic_gain_control(&self, on: bool) {
        self.agc.store(on, Ordering::Release);
    }
    pub fn push_to_talk(&self) -> bool {
        self.push_to_talk.load(Ordering::Acquire)
    }
    pub fn set_push_to_talk(&self, on: bool) {
        self.push_to_talk.store(on, Ordering::Release);
    }
    pub fn push_to_talk_held(&self) -> bool {
        self.push_to_talk_held.load(Ordering::Acquire)
    }
    /// The keybind went down or up (`PUSH_TO_TALK_STATE_CHANGE`).
    pub fn set_push_to_talk_held(&self, held: bool) {
        self.push_to_talk_held.store(held, Ordering::Release);
    }
    pub fn push_to_talk_delay_ms(&self) -> u32 {
        self.push_to_talk_delay.load(Ordering::Acquire)
    }
    pub fn set_push_to_talk_delay_ms(&self, ms: u32) {
        self.push_to_talk_delay
            .store(ms.min(2_000), Ordering::Release);
    }
    pub fn threshold_db(&self) -> f32 {
        f32::from_bits(self.threshold.load(Ordering::Acquire))
    }
    pub fn set_threshold_db(&self, db: f32) {
        self.threshold
            .store(db.clamp(-100.0, 0.0).to_bits(), Ordering::Release);
    }
    pub fn auto_threshold(&self) -> bool {
        self.auto_threshold.load(Ordering::Acquire)
    }
    pub fn set_auto_threshold(&self, on: bool) {
        self.auto_threshold.store(on, Ordering::Release);
    }
    pub fn advanced_voice_activity(&self) -> bool {
        self.advanced_voice_activity.load(Ordering::Acquire)
    }
    pub fn set_advanced_voice_activity(&self, on: bool) {
        self.advanced_voice_activity.store(on, Ordering::Release);
    }
    /// The microphone's level in dB (-100 when silent) and whether it is being sent: the official `VoiceActivity`
    /// event's level and `VOICE` flag.
    pub fn meter(&self) -> (f32, bool) {
        (
            f32::from_bits(self.level.load(Ordering::Acquire)),
            self.voice.load(Ordering::Acquire),
        )
    }
    pub(crate) fn set_meter(&self, level: f32, voice: bool) {
        self.level.store(level.to_bits(), Ordering::Release);
        self.voice.store(voice, Ordering::Release);
    }
}

/// What the processor is set to, compared each frame with the prefs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Settings {
    suppression: Suppression,
    echo: bool,
    room_echo: bool,
    agc: bool,
    /// The voice gate listens to the network, whatever suppresses the noise.
    detector: bool,
}

/// The DPDFNet network of one microphone, on the audio worker itself: a 10 ms block takes it under 1 ms. Its weights
/// load on a thread of their own (some 20 ms), so that choosing it never holds up the call's playback.
enum Network {
    Loading(mpsc::Receiver<Denoiser>),
    Ready(Box<Denoiser>),
}

impl Network {
    fn start() -> Self {
        let (send, receive) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new()
            .name("dc-voice-denoise".into())
            .spawn(move || {
                let _ = send.send(Denoiser::new());
            });
        match spawned {
            Ok(_) => Network::Loading(receive),
            Err(_) => Network::Ready(Box::default()),
        }
    }

    fn ready(&mut self) -> Option<&mut Denoiser> {
        if let Network::Loading(receive) = self {
            *self = match receive.try_recv() {
                Ok(denoiser) => Network::Ready(Box::new(denoiser)),
                Err(mpsc::TryRecvError::Empty) => return None,
                // The thread went away without an answer.
                Err(mpsc::TryRecvError::Disconnected) => Network::Ready(Box::default()),
            };
        }
        match self {
            Network::Ready(denoiser) => Some(denoiser),
            Network::Loading(_) => None,
        }
    }
}

/// How far the network has fallen behind the microphone on a processor too slow for it: every frame that takes longer
/// than 16 of its 20 ms adds the excess, every other one takes some back.
#[derive(Default)]
struct Behind(Duration);

impl Behind {
    const FAIR: Duration = Duration::from_millis(16);
    /// One stall (the machine slept, a debugger stopped it) is not a slow processor.
    const MOST_AT_ONCE: Duration = Duration::from_millis(50);
    const TOO_FAR: Duration = Duration::from_millis(500);

    /// Whether the network has to be given up.
    fn after(&mut self, took: Duration) -> bool {
        self.0 = (self.0 + took.min(Self::MOST_AT_ONCE)).saturating_sub(Self::FAIR);
        self.0 > Self::TOO_FAR
    }
}

pub(crate) struct Processor {
    /// Echo cancellation.
    webrtc: AudioProcessing,
    /// The standard noise suppressor.
    standard: Option<AudioProcessing>,
    /// The frames on their way out while the network listens to them and another suppressor, or none, works on them:
    /// it tells a block is speech `Processor::LISTENING` samples after it heard it.
    listened: std::collections::VecDeque<f32>,
    room: Option<crate::dereverb::Dereverb>,
    network: Option<Network>,
    behind: Behind,
    /// This processor cannot run the network in time: the standard suppressor stands in for it.
    too_slow: bool,
    /// WebRTC's AGC2, adaptive digital only, last in the chain.
    gain: Option<AudioProcessing>,
    settings: Option<Settings>,
    /// Energy after echo cancellation and noise suppression, before gain control, since the last
    /// [`Processor::take_suppressed_energy`].
    suppressed: f64,
}

pub(crate) fn webrtc(config: Config) -> AudioProcessing {
    AudioProcessing::builder()
        .config(config)
        .capture_config(StreamConfig::new(48_000, 1))
        .render_config(StreamConfig::new(48_000, 1))
        .build()
}

/// The desktop client's AGC2 parameters (754712 `eQ`), which its `nn()` applies whenever automatic gain control
/// is on, whatever noise suppression is chosen. AGC2 raises its gain only after a run of frames its voice detector
/// is confident are speech (sonora-agc2 `AdaptiveDigitalGainController`), so a pause after a denoiser does not build
/// up a boost; a slower, lower-capped AGC behind the denoiser left speech 10-12 dB quieter than the desktop client
/// for the first seconds of a call.
pub(crate) fn gain_config() -> Config {
    Config {
        gain_controller2: Some(GainController2 {
            input_volume_controller: false,
            adaptive_digital: Some(AdaptiveDigital {
                headroom_db: 5.0,
                max_gain_db: 50.0,
                initial_gain_db: 15.0,
                max_gain_change_db_per_second: 6.0,
                max_output_noise_level_dbfs: -50.0,
            }),
            fixed_digital: FixedDigital { gain_db: 0.0 },
        }),
        ..Default::default()
    }
}

fn webrtc_config(settings: Settings) -> Config {
    Config {
        echo_canceller: settings.echo.then_some(EchoCanceller {
            enforce_high_pass_filtering: true,
            transparent_mode: sonora::config::TransparentModeType::Hmm,
        }),
        ..Default::default()
    }
}

/// Standard: WebRTC's noise suppressor.
fn standard_config() -> Config {
    let suppression = NoiseSuppression {
        // The high (18 dB) setting can mistake the quiet part of a word for
        // background, then release it at full level. WebRTC's default is 12 dB.
        level: NoiseSuppressionLevel::Moderate,
        ..Default::default()
    };
    Config {
        noise_suppression: Some(suppression),
        ..Default::default()
    }
}

/// The frame through noise suppression or gain control, in place.
fn apply(processing: &mut AudioProcessing, frame: &mut Frame) {
    for block in frame.as_chunks_mut::<BLOCK>().0 {
        let mut output = [0.0; BLOCK];
        if processing
            .process_capture_f32(&[&block[..]], &mut [&mut output])
            .is_ok()
        {
            block.copy_from_slice(&output);
        }
    }
}

fn clean(sample: &mut f32) {
    *sample = if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    };
}

impl Processor {
    pub fn new() -> Self {
        Self {
            webrtc: webrtc(Config::default()),
            standard: None,
            listened: Default::default(),
            room: None,
            network: None,
            behind: Behind::default(),
            too_slow: false,
            gain: None,
            settings: None,
            suppressed: 0.0,
        }
    }

    /// The energy between noise suppression and gain control since the last call, for the call's debug log.
    pub fn take_suppressed_energy(&mut self) -> f64 {
        std::mem::take(&mut self.suppressed)
    }

    /// Follows the prefs: WebRTC's config when echo changes, the network loaded when it suppresses the noise
    /// or the gate listens to it (`gated`), and dropped when neither does.
    fn follow(&mut self, prefs: &ProcessingPrefs, gated: bool) {
        let chosen = prefs.suppression();
        let settings = Settings {
            suppression: if chosen == Suppression::Dpdfnet && self.too_slow {
                Suppression::Standard
            } else {
                chosen
            },
            echo: prefs.echo_cancellation(),
            room_echo: prefs.room_echo(),
            agc: prefs.automatic_gain_control(),
            detector: gated
                && !self.too_slow
                && prefs.auto_threshold()
                && prefs.advanced_voice_activity()
                && !prefs.push_to_talk(),
        };
        if self.settings == Some(settings) {
            return;
        }
        debug!(?settings, "voice microphone processing");
        if self.settings.is_none_or(|old| old.echo != settings.echo) {
            self.webrtc.apply_config(webrtc_config(settings));
        }
        if settings.suppression != Suppression::Standard {
            self.standard = None;
        } else if self.standard.is_none() {
            self.standard = Some(webrtc(standard_config()));
        }
        if !settings.agc {
            self.gain = None;
        } else if self.gain.is_none() {
            self.gain = Some(webrtc(gain_config()));
        }
        if !settings.room_echo {
            self.room = None;
        } else if self.room.is_none() {
            self.room = Some(crate::dereverb::Dereverb::new());
        }
        if settings.suppression != Suppression::Dpdfnet && !settings.detector {
            self.network = None;
        } else if self.network.is_none() {
            self.network = Some(Network::start());
        }
        self.settings = Some(settings);
    }

    /// A gap in the microphone (mute, a reopened device): the processors forget what came before.
    pub fn reset(&mut self) {
        let config = StreamConfig::new(48_000, 1);
        self.webrtc.initialize(config, config, config, config);
        if let Some(standard) = &mut self.standard {
            standard.initialize(config, config, config, config);
        }
        self.listened.clear();
        if self.room.is_some() {
            self.room = Some(crate::dereverb::Dereverb::new());
        }
        if let Some(Network::Ready(denoiser)) = &mut self.network {
            denoiser.reset();
        }
    }

    /// What the speakers are about to play, the echo canceller's reference.
    pub fn render(&mut self, frame: &Frame, prefs: &ProcessingPrefs) {
        if self.settings.is_none() {
            self.follow(prefs, false);
        }
        if !self.settings.is_some_and(|settings| settings.echo) {
            return;
        }
        let mut output = [0.0; BLOCK];
        for block in frame.as_chunks::<BLOCK>().0 {
            if self
                .webrtc
                .process_render_f32(&[block], &mut [&mut output])
                .is_err()
            {
                debug!("echo cancellation could not take the speakers' audio");
                return;
            }
        }
    }

    /// The microphone's frame, processed in place.
    pub fn capture(&mut self, frame: &mut Frame, prefs: &ProcessingPrefs) {
        self.follow(prefs, false);
        self.suppress(frame);
        self.control_gain(frame);
    }

    /// The microphone's frame, processed in place, for the voice gate: gives back the share of each 10 ms block the
    /// network heard as speech, when the gate decides by it.
    pub fn capture_gated(
        &mut self,
        frame: &mut Frame,
        prefs: &ProcessingPrefs,
    ) -> Option<[f32; 2]> {
        self.follow(prefs, true);
        let speech = self.suppress(frame);
        self.wait_for_network(frame);
        self.control_gain(frame);
        // A manual threshold hears what the network took out, too: a key loud enough for it goes out as silence.
        let taken_out = prefs.suppression() == Suppression::Dpdfnet && !prefs.auto_threshold();
        speech.filter(|_| taken_out || self.settings.is_some_and(|settings| settings.detector))
    }

    /// Samples from a sound to the network's word on it, where the network only listens. Without them the gate would
    /// open after the first consonant.
    const LISTENING: usize = 3 * BLOCK;

    fn wait_for_network(&mut self, frame: &mut Frame) {
        if !self
            .settings
            .is_some_and(|settings| settings.detector && settings.suppression != Suppression::Dpdfnet)
        {
            self.listened.clear();
            return;
        }
        if self.listened.is_empty() {
            self.listened.resize(Self::LISTENING, 0.0);
        }
        self.listened.extend(frame.iter());
        for (sample, earlier) in frame.iter_mut().zip(self.listened.drain(..960)) {
            *sample = earlier;
        }
    }

    fn control_gain(&mut self, frame: &mut Frame) {
        if let Some(gain) = &mut self.gain {
            apply(gain, frame);
        }
        frame.iter_mut().for_each(clean);
    }

    /// Everything before gain control.
    fn suppress(&mut self, frame: &mut Frame) -> Option<[f32; 2]> {
        let settings = self.settings?;
        frame.iter_mut().for_each(clean);
        for block in frame.as_chunks_mut::<BLOCK>().0 {
            if settings.echo {
                let mut output = [0.0; BLOCK];
                let processed = self
                    .webrtc
                    .process_capture_f32(&[&block[..]], &mut [&mut output]);
                match processed {
                    Ok(()) => block.copy_from_slice(&output),
                    Err(_) => debug!("echo cancellation could not process the microphone"),
                }
            }
            if let Some(room) = &mut self.room {
                room.block(block);
            }
        }
        let speech = self.run_network(frame, settings.suppression == Suppression::Dpdfnet);
        if let Some(standard) = &mut self.standard {
            apply(standard, frame);
        }
        self.suppressed += frame
            .iter()
            .map(|s| f64::from(*s) * f64::from(*s))
            .sum::<f64>();
        speech
    }

    /// The frame through the network, which takes the noise out of it (`suppresses`) or only listens. Silence goes
    /// out for the moment it takes to load.
    fn run_network(&mut self, frame: &mut Frame, suppresses: bool) -> Option<[f32; 2]> {
        let network = self.network.as_mut()?;
        let Some(denoiser) = network.ready() else {
            if suppresses {
                *frame = [0.0; 960];
            }
            return None;
        };
        let started = Instant::now();
        let mut heard = *frame;
        let mut speech = [0.0; 2];
        for (speech, block) in speech.iter_mut().zip(heard.as_chunks_mut::<BLOCK>().0) {
            *speech = denoiser.process(block);
        }
        if suppresses {
            *frame = heard;
        }
        if self.behind.after(started.elapsed()) {
            warn!("this processor is too slow for DPDFNet; standard noise suppression instead");
            self.too_slow = true;
        }
        Some(speech)
    }

    /// The network, when chosen, is loaded.
    #[cfg(test)]
    pub(crate) fn network_ready(&mut self) -> bool {
        self.network.as_mut().is_none_or(|network| network.ready().is_some())
    }

    /// Runs `capture_gated`, giving back the frame right after noise suppression (before gain control) with what the
    /// gate is told.
    #[cfg(test)]
    pub(crate) fn capture_probe(
        &mut self,
        frame: &mut Frame,
        prefs: &ProcessingPrefs,
    ) -> (Frame, Option<[f32; 2]>) {
        self.follow(prefs, true);
        let speech = self.suppress(frame);
        self.wait_for_network(frame);
        let denoised = *frame;
        self.control_gain(frame);
        (denoised, speech)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The desktop client's AGC2 (754712 `eQ`): adaptive digital only, 5 dB headroom, up to 50 dB of gain starting
    /// at 15 dB and moving at most 6 dB a second, noise held under -50 dBFS, no fixed gain.
    #[test]
    fn gain_control_follows_the_desktop_clients_agc2() {
        let gain = gain_config().gain_controller2.unwrap();
        assert!(!gain.input_volume_controller, "enableAnalog: false");
        let adaptive = gain.adaptive_digital.unwrap();
        assert_eq!(adaptive.headroom_db, 5.0);
        assert_eq!(adaptive.max_gain_db, 50.0);
        assert_eq!(adaptive.initial_gain_db, 15.0);
        assert_eq!(adaptive.max_gain_change_db_per_second, 6.0);
        assert_eq!(adaptive.max_output_noise_level_dbfs, -50.0);
        assert_eq!(gain.fixed_digital.gain_db, 0.0);
    }

    /// Every suppression choice gets the same gain control, and turning AGC off drops it.
    #[test]
    fn every_suppression_choice_gets_the_same_gain_control() {
        for suppression in [
            Suppression::None,
            Suppression::Standard,
            Suppression::Dpdfnet,
        ] {
            let prefs = ProcessingPrefs::new();
            prefs.set_suppression(suppression);
            prefs.set_automatic_gain_control(true);
            let mut processor = Processor::new();
            processor.follow(&prefs, false);
            assert!(processor.gain.is_some(), "{suppression:?}");
            prefs.set_automatic_gain_control(false);
            processor.follow(&prefs, false);
            assert!(processor.gain.is_none(), "{suppression:?}");
        }
    }

    /// One long stall is not a slow processor; a processor that needs more than its time every frame is.
    #[test]
    fn the_network_is_given_up_only_where_it_cannot_keep_up() {
        let ms = Duration::from_millis;
        let mut behind = Behind::default();
        assert!(!behind.after(ms(5_000)));
        assert!((0..500).all(|_| !behind.after(ms(2))));
        assert!((0..500).all(|_| !behind.after(ms(15))));
        let given_up = (0..500).position(|_| behind.after(ms(30)));
        assert_eq!(given_up, Some(35), "after 0.7 s at half its speed");
        let prefs = ProcessingPrefs::new();
        let mut processor = Processor::new();
        processor.too_slow = true;
        processor.capture_gated(&mut [0.0; 960], &prefs);
        assert!(processor.network.is_none());
        assert_eq!(
            processor.settings.unwrap().suppression,
            Suppression::Standard
        );
    }

    fn energy(frames: &[Frame]) -> f32 {
        frames
            .iter()
            .flat_map(|frame| frame.iter())
            .map(|sample| sample * sample)
            .sum()
    }

    /// A tone the speakers play comes back into the microphone quieter and later; with echo cancellation on,
    /// once AEC3 has adapted, far less of it is sent than without.
    #[test]
    fn echo_cancellation_takes_out_what_the_speakers_played() {
        let prefs = ProcessingPrefs::new();
        prefs.set_suppression(Suppression::None);
        let run = |echo: bool| {
            prefs.set_echo_cancellation(echo);
            let mut processor = Processor::new();
            let mut seed = 1u32;
            let mut noise = move || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            };
            let mut played: Vec<f32> = Vec::new();
            let mut sent = Vec::new();
            for index in 0..300 {
                let mut speaker = [0.0f32; 960];
                for sample in &mut speaker {
                    *sample = noise() * 0.5;
                }
                processor.render(&speaker, &prefs);
                played.extend_from_slice(&speaker);
                // 10 ms of delay and half the level, as a room would send it back.
                let mut microphone = [0.0f32; 960];
                for (offset, sample) in microphone.iter_mut().enumerate() {
                    let at = played.len() as isize - 960 + offset as isize - 480;
                    if at >= 0 {
                        *sample = played[at as usize] * 0.5;
                    }
                }
                processor.capture(&mut microphone, &prefs);
                if index >= 200 {
                    sent.push(microphone);
                }
            }
            energy(&sent)
        };
        let without = run(false);
        let with = run(true);
        assert!(
            with < without * 0.1,
            "echo left: {with} of {without} without cancellation"
        );
    }

    /// The network loads off the worker, silence going out until then, and turns steady noise down.
    #[test]
    fn the_network_loads_and_turns_noise_down() {
        let prefs = ProcessingPrefs::new();
        prefs.set_echo_cancellation(false);
        let mut processor = Processor::new();
        let mut first = [0.1f32; 960];
        processor.capture(&mut first, &prefs);
        assert!(first.iter().all(|sample| sample.abs() < 0.05), "no raw microphone");
        let mut processor = crate::speech_lab::ready_processor(&prefs);
        let mut seed = 7u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.05
        };
        let mut input = Vec::new();
        let mut output = Vec::new();
        for index in 0..150 {
            let mut frame: Frame = std::array::from_fn(|_| noise());
            let before = frame;
            processor.capture(&mut frame, &prefs);
            if index >= 50 {
                input.push(before);
                output.push(frame);
            }
        }
        let (before, after) = (energy(&input), energy(&output));
        assert!(after < before * 0.01, "noise left: {after} of {before}");
    }

    /// Standard is WebRTC's suppressor: steady noise comes out quieter once it has learned it.
    #[test]
    fn standard_suppression_turns_steady_noise_down() {
        let prefs = ProcessingPrefs::new();
        prefs.set_echo_cancellation(false);
        prefs.set_suppression(Suppression::Standard);
        let mut processor = Processor::new();
        let mut seed = 11u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.05
        };
        let (mut input, mut output) = (Vec::new(), Vec::new());
        for index in 0..300 {
            let mut frame = [0.0f32; 960];
            for sample in &mut frame {
                *sample = noise();
            }
            let before = frame;
            processor.capture(&mut frame, &prefs);
            if index >= 150 {
                input.push(before);
                output.push(frame);
            }
        }
        let (before, after) = (energy(&input), energy(&output));
        assert!(after < before * 0.5, "noise left: {after} of {before}");
    }

    /// A gap in the microphone (each unmute) starts the network afresh, and the voice keeps its delay.
    #[test]
    fn the_network_keeps_its_delay_across_restarts() {
        let prefs = ProcessingPrefs::new();
        prefs.set_echo_cancellation(false);
        prefs.set_automatic_gain_control(false);
        let mut processor = crate::speech_lab::ready_processor(&prefs);
        let mut seed = 3u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.15
        };
        // Half a second of a voiced sound (150 Hz and its harmonics, its loudness wavering) over a noise floor, the
        // processors restarted before each, as an unmute does.
        const FRAMES: usize = 25;
        let mut lags = Vec::new();
        for _ in 0..6 {
            processor.reset();
            let (mut input, mut output) = (Vec::new(), Vec::new());
            for index in 0..FRAMES {
                let mut frame = [0.0f32; 960];
                for (i, sample) in frame.iter_mut().enumerate() {
                    let t = (index * 960 + i) as f32 / 48_000.0;
                    let envelope = 0.15 * (1.0 + (2.0 * std::f32::consts::PI * 3.0 * t).sin());
                    *sample = noise()
                        + envelope
                            * (1..8)
                                .map(|h| {
                                    (2.0 * std::f32::consts::PI * 150.0 * h as f32 * t).sin()
                                        / h as f32
                                })
                                .sum::<f32>();
                }
                input.extend_from_slice(&frame);
                processor.capture(&mut frame, &prefs);
                output.extend_from_slice(&frame);
            }
            // The delay at which the output's loudness best follows the input's, in 10 ms steps up to 400 ms.
            let envelope = |signal: &[f32]| -> Vec<f32> {
                signal
                    .chunks(480)
                    .map(|block| block.iter().map(|s| s * s).sum::<f32>().sqrt())
                    .collect()
            };
            let (a, b) = (envelope(&input), envelope(&output));
            let mean = |x: &[f32]| x.iter().sum::<f32>() / x.len() as f32;
            let (ma, mb) = (mean(&a), mean(&b));
            let best = (0..40)
                .max_by(|&x, &y| {
                    let score = |lag: usize| -> f32 {
                        (0..a.len() - lag)
                            .map(|i| (a[i] - ma) * (b[i + lag] - mb))
                            .sum::<f32>()
                    };
                    score(x).total_cmp(&score(y))
                })
                .unwrap();
            lags.push(best * 10);
        }
        assert!(
            lags.iter().all(|ms| *ms <= 60),
            "the voice fell behind across restarts (ms after each restart): {lags:?}"
        );
    }

    /// The network runs while it takes the noise out or while the gate listens to it, and not otherwise.
    #[test]
    fn the_network_runs_only_while_something_uses_it() {
        let prefs = ProcessingPrefs::new();
        let mut processor = Processor::new();
        let mut frame = [0.0f32; 960];
        processor.capture(&mut frame, &prefs);
        assert!(processor.network.is_some());
        prefs.set_suppression(Suppression::Standard);
        processor.capture(&mut frame, &prefs);
        assert!(processor.network.is_none(), "a recording has no gate");
        processor.capture_gated(&mut frame, &prefs);
        assert!(processor.network.is_some(), "Advanced Voice Activity");
        for turn_off in [
            ProcessingPrefs::set_push_to_talk as fn(&ProcessingPrefs, bool),
            |prefs, on| prefs.set_auto_threshold(!on),
            |prefs, on| prefs.set_advanced_voice_activity(!on),
        ] {
            turn_off(&prefs, true);
            processor.capture_gated(&mut frame, &prefs);
            assert!(processor.network.is_none());
            turn_off(&prefs, false);
            processor.capture_gated(&mut frame, &prefs);
            assert!(processor.network.is_some());
        }
    }
}
