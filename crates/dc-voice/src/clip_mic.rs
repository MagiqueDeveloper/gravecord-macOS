//! Standalone microphone capture for Clips recorded without streaming and outside a voice call.
//!
//! Opens only the chosen (or default) input device through `audio::open_input`, runs the same
//! `Processor` (echo cancellation, room echo, noise suppression, AGC) and `Gate` (voice activity
//! or push-to-talk) as calls and Mic Test, and forwards open frames and speaking transitions to
//! `dc_clips::Recorder`. Never opens an output device.

use super::{Frame, Gate, InputStream, RING, open_input, prefs, process_frame_inner, sanitize};
use crate::process::ProcessingPrefs;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

/// Delay before retrying after the microphone cannot be opened or disconnects.
pub const CLIP_MIC_RETRY_DELAY: Duration = Duration::from_secs(10);

/// Tracks microphone open failures so the worker logs and reports once per outage and waits
/// [`CLIP_MIC_RETRY_DELAY`] before retrying.
#[derive(Debug)]
pub(crate) struct RetryState {
    retry_at: Instant,
    reported: bool,
}

impl RetryState {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            retry_at: now,
            reported: false,
        }
    }

    pub(crate) fn can_attempt(&self, now: Instant) -> bool {
        now >= self.retry_at
    }

    pub(crate) fn on_success(&mut self) {
        self.reported = false;
    }

    pub(crate) fn on_device_changed(&mut self, now: Instant) {
        self.retry_at = now;
        self.reported = false;
    }

    /// Records a failure and schedules the next retry. Returns `true` only on the first failure
    /// since startup, the last open, or the last input-device change.
    pub(crate) fn on_failure(&mut self, now: Instant) -> bool {
        self.retry_at = now + CLIP_MIC_RETRY_DELAY;
        !std::mem::replace(&mut self.reported, true)
    }
}

/// Processes 20 ms 48 kHz mono microphone frames through the shared voice processor and gate and
/// pushes open frames and speaking transitions into a `dc_clips::Recorder`.
pub struct ClipMicPipeline {
    user_id: u64,
    recorder: &'static dc_clips::Recorder,
    processor: crate::process::Processor,
    voice: crate::gate::Gate,
    speaking: Arc<AtomicBool>,
    capturing: bool,
}

impl ClipMicPipeline {
    /// Creates a pipeline targeting `recorder` for `user_id`.
    pub fn new(user_id: u64, recorder: &'static dc_clips::Recorder) -> Self {
        Self::with_speaking(user_id, recorder, Arc::new(AtomicBool::new(false)))
    }

    pub(crate) fn with_speaking(
        user_id: u64,
        recorder: &'static dc_clips::Recorder,
        speaking: Arc<AtomicBool>,
    ) -> Self {
        Self {
            user_id,
            recorder,
            processor: crate::process::Processor::new(),
            voice: crate::gate::Gate::new(),
            speaking,
            capturing: false,
        }
    }

    /// Clears processor state and closes any active speaking interval at `now_ms`.
    pub fn reset_at(&mut self, now_ms: u64) {
        self.capturing = false;
        self.processor.reset();
        if self.speaking.swap(false, Ordering::AcqRel) {
            self.recorder.push_speaking_at(self.user_id, false, now_ms);
        }
    }

    /// Clears processor state and closes any active speaking interval now.
    pub fn reset(&mut self) {
        self.reset_at(dc_clips::now_ms());
    }

    /// Applies an immediate mute change at `now_ms`.
    pub fn set_muted_at(&mut self, muted: bool, now_ms: u64) {
        if muted {
            self.capturing = false;
            if self.speaking.swap(false, Ordering::AcqRel) {
                self.recorder.push_speaking_at(self.user_id, false, now_ms);
            }
        }
    }

    /// Applies an immediate mute change now.
    pub fn set_muted(&mut self, muted: bool) {
        self.set_muted_at(muted, dc_clips::now_ms());
    }

    /// Applies `input_gain` (matching `Capture::process`) and runs [`Self::push_frame_at`].
    pub fn push_raw_frame_at(
        &mut self,
        mut frame: [f32; 960],
        input_gain: f32,
        muted: bool,
        processing: &ProcessingPrefs,
        now_ms: u64,
    ) -> bool {
        let gain = input_gain.clamp(0.0, 1.0);
        for sample in &mut frame {
            *sample = sanitize(*sample) * gain;
        }
        self.push_frame_at(frame, muted, processing, now_ms)
    }

    /// Processes one 20 ms 48 kHz mono frame through the shared processor and gate and forwards it
    /// to the clip recorder when open. Returns `true` when the gate was open and the frame was pushed.
    pub fn push_frame_at(
        &mut self,
        frame: [f32; 960],
        muted: bool,
        processing: &ProcessingPrefs,
        now_ms: u64,
    ) -> bool {
        self.push_frame_guarded(frame, muted, processing, now_ms, None)
    }

    fn push_frame_guarded(
        &mut self,
        mut frame: Frame,
        muted: bool,
        processing: &ProcessingPrefs,
        now_ms: u64,
        gate: Option<&Gate>,
    ) -> bool {
        if muted || gate.is_some_and(|g| !g.capture()) {
            self.set_muted_at(true, now_ms);
            return false;
        }
        if !self.capturing {
            self.capturing = true;
            self.processor.reset();
        }
        let open = process_frame_inner(
            &mut frame,
            &mut self.processor,
            &mut self.voice,
            processing,
            false,
        );
        // Re-check mute and stop after processing so an instant mute or voice call takeover
        // never leaks a processed frame or stale speaking transition into the clip recorder.
        if gate.is_some_and(|g| !g.capture()) {
            self.capturing = false;
            return false;
        }
        if open {
            if !self.speaking.swap(true, Ordering::AcqRel) {
                self.recorder.push_speaking_at(self.user_id, true, now_ms);
            }
            self.recorder.push_user_voice_at(self.user_id, &frame, now_ms);
        } else if self.speaking.swap(false, Ordering::AcqRel) {
            self.recorder.push_speaking_at(self.user_id, false, now_ms);
        }
        open
    }

    /// Closes any active speaking interval at `now_ms`.
    pub fn finish_at(&mut self, now_ms: u64) {
        if self.speaking.swap(false, Ordering::AcqRel) {
            self.recorder.push_speaking_at(self.user_id, false, now_ms);
        }
    }
}

impl Drop for ClipMicPipeline {
    fn drop(&mut self) {
        self.finish_at(dc_clips::now_ms());
    }
}

/// Owns the standalone clip microphone worker. Dropping it stops the worker immediately,
/// clears the speaking state, and closes the input device.
pub struct ClipMic {
    user_id: u64,
    recorder: &'static dc_clips::Recorder,
    gate: Arc<Gate>,
    speaking: Arc<AtomicBool>,
    failure: Arc<Mutex<Option<&'static str>>>,
    thread: std::thread::Thread,
}

impl ClipMic {
    /// Starts the input-only microphone worker for `user_id` feeding `dc_clips::recorder()`.
    pub fn start(user_id: u64, muted: bool) -> Result<Self, &'static str> {
        let recorder = dc_clips::recorder();
        let gate = Arc::new(Gate {
            command: Some(&crate::clip_command::TAP),
            ..Gate::default()
        });
        gate.ready.store(true, Ordering::Release);
        gate.muted.store(muted, Ordering::Release);
        let speaking = Arc::new(AtomicBool::new(false));
        let failure = Arc::new(Mutex::new(None));
        let worker_gate = Arc::clone(&gate);
        let worker_speaking = Arc::clone(&speaking);
        let worker_failure = Arc::clone(&failure);
        let handle = std::thread::Builder::new()
            .name("dc-voice-clip-mic".into())
            .spawn(move || {
                run_clip_mic(
                    user_id,
                    recorder,
                    &worker_gate,
                    worker_speaking,
                    &worker_failure,
                );
            })
            .map_err(|_| "Could not start clip microphone worker")?;
        Ok(Self {
            user_id,
            recorder,
            gate,
            speaking,
            failure,
            thread: handle.thread().clone(),
        })
    }

    /// The user id this capture records under.
    pub fn user_id(&self) -> u64 {
        self.user_id
    }

    /// Updates the mute/deafen state immediately without waiting for a poll tick.
    pub fn set_muted(&self, muted: bool) {
        if self.gate.muted.swap(muted, Ordering::AcqRel) != muted {
            self.gate.capture_generation.fetch_add(1, Ordering::AcqRel);
            if muted && self.speaking.swap(false, Ordering::AcqRel) {
                self.recorder.push_speaking(self.user_id, false);
            }
            self.thread.unpark();
        }
    }

    /// Returns a newly reported microphone open/disconnect error once, if any.
    pub fn take_failure(&self) -> Option<&'static str> {
        self.failure.lock().ok().and_then(|mut slot| slot.take())
    }
}

impl Drop for ClipMic {
    fn drop(&mut self) {
        self.gate.stopped.store(true, Ordering::Release);
        self.gate.ready.store(false, Ordering::Release);
        if self.speaking.swap(false, Ordering::AcqRel) {
            self.recorder.push_speaking(self.user_id, false);
        }
        self.thread.unpark();
    }
}

fn store_failure(slot: &Mutex<Option<&'static str>>, message: &'static str) {
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(message);
    }
}

fn run_clip_mic(
    user_id: u64,
    recorder: &'static dc_clips::Recorder,
    gate: &Arc<Gate>,
    speaking: Arc<AtomicBool>,
    failure: &Mutex<Option<&'static str>>,
) {
    let host = cpal::default_host();
    let waiter = dc_media::throttle::Waiter::new();
    let _audio_prio = dc_media::throttle::AudioPriority::acquire();
    let mut input_stream: Option<InputStream> = None;
    let mut input_ring: rtrb::Consumer<Frame> = rtrb::RingBuffer::new(RING).1;
    let mut input_on = crate::audio::OpenedOn::default();
    let mut follow = crate::audio::Follow::new();
    let mut devices = prefs().input_generation.load(Ordering::Acquire);
    let mut retry = RetryState::new(Instant::now());
    let mut pipeline = ClipMicPipeline::with_speaking(user_id, recorder, speaking);

    while !gate.stopped.load(Ordering::Acquire) {
        let now = Instant::now();
        let chosen = prefs().input_generation.load(Ordering::Acquire);
        let moved = input_stream.is_some() && follow.input_moved(&input_on, now);
        if chosen != devices || moved {
            devices = chosen;
            input_stream = None;
            pipeline.reset();
            retry.on_device_changed(now);
        }

        if gate.input_failed.swap(false, Ordering::AcqRel) && input_stream.is_some() {
            input_stream = None;
            pipeline.reset();
            if retry.on_failure(now) {
                warn!("clip microphone stream failed; retrying later");
                store_failure(
                    failure,
                    "Microphone disconnected; clips will continue without your voice",
                );
            }
        }

        if input_stream.is_none() && retry.can_attempt(now) {
            match open_input(&host, gate) {
                Ok((stream, ring, on)) => {
                    input_stream = Some(stream);
                    input_ring = ring;
                    input_on = on;
                    retry.on_success();
                    debug!("clip microphone opened");
                }
                Err(error) => {
                    if retry.on_failure(now) {
                        warn!("clip microphone unavailable: {error}");
                        store_failure(failure, error);
                    }
                }
            }
        }

        let muted = gate.muted.load(Ordering::Acquire);
        if muted {
            pipeline.set_muted(true);
        }

        if input_stream.is_some() {
            for _ in 0..RING {
                if gate.stopped.load(Ordering::Acquire) {
                    break;
                }
                let Ok(frame) = input_ring.pop() else {
                    break;
                };
                let muted = gate.muted.load(Ordering::Acquire);
                pipeline.push_frame_guarded(
                    frame,
                    muted,
                    &prefs().processing,
                    dc_clips::now_ms(),
                    Some(gate),
                );
            }
            waiter.sleep(Duration::from_millis(5));
        } else {
            waiter.sleep(Duration::from_millis(10));
        }
    }

    drop(input_stream);
    pipeline.finish_at(dc_clips::now_ms());
    debug!("clip microphone stopped");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::Suppression;

    fn voiced_frame(phase: &mut f32, level: f32) -> Frame {
        std::array::from_fn(|_| {
            *phase += std::f32::consts::TAU * 180.0 / 48_000.0;
            let harmonic: f32 = (1..8).map(|h| (*phase * h as f32).sin() / h as f32).sum();
            (harmonic * level).clamp(-0.95, 0.95)
        })
    }

    fn keyframe_at(tap: &dc_clips::Tap, now_ms: u64, pts: u32) {
        let mut generator = dc_media::synthetic::Generator::new(160, 96, 30, 800_000).unwrap();
        let mut frame = generator.next(true).unwrap().expect("keyframe");
        frame.timestamp = pts;
        tap.push_video_at(&frame, now_ms);
    }

    #[test]
    fn retry_state_reports_once_and_waits_for_delay_or_device_change() {
        let t0 = Instant::now();
        let mut retry = RetryState::new(t0);
        assert!(retry.can_attempt(t0));

        // First failure logs/reports once and defers retries by CLIP_MIC_RETRY_DELAY.
        assert!(retry.on_failure(t0));
        assert!(!retry.can_attempt(t0 + Duration::from_secs(1)));
        assert!(!retry.can_attempt(t0 + CLIP_MIC_RETRY_DELAY - Duration::from_millis(1)));
        assert!(retry.can_attempt(t0 + CLIP_MIC_RETRY_DELAY));

        // A second consecutive failure does not log/report again.
        let t1 = t0 + CLIP_MIC_RETRY_DELAY;
        assert!(!retry.on_failure(t1));
        assert!(!retry.can_attempt(t1 + Duration::from_secs(5)));

        // Switching input device retries immediately and re-arms one-time reporting.
        let t2 = t1 + Duration::from_secs(2);
        retry.on_device_changed(t2);
        assert!(retry.can_attempt(t2));
        assert!(retry.on_failure(t2));

        // Recovering re-arms reporting for any future outage.
        retry.on_success();
        assert!(retry.on_failure(t2 + CLIP_MIC_RETRY_DELAY));
    }

    #[test]
    fn synthetic_pipeline_records_user_voice_track_and_speaking_timeline() {
        let recorder = dc_clips::standalone();
        recorder.configure(true, 30_000);
        recorder.announce_source(dc_clips::SourceInfo {
            name: "Solo Game".into(),
            application_id: None,
        });
        let tap = recorder.attach();

        let prefs = ProcessingPrefs::new();
        prefs.set_suppression(Suppression::None);
        prefs.set_echo_cancellation(false);
        prefs.set_automatic_gain_control(false);
        prefs.set_auto_threshold(false);
        prefs.set_threshold_db(-50.0);

        let user_id = 42_007u64;
        let mut pipeline = ClipMicPipeline::new(user_id, recorder);
        keyframe_at(&tap, 10_000, 0);
        keyframe_at(&tap, 11_000, 90_000);

        let mut phase = 0.0f32;
        let mut opened = 0usize;
        for step in 0..20u64 {
            let t = 10_200 + step * 20;
            let frame = voiced_frame(&mut phase, 0.35);
            if pipeline.push_raw_frame_at(frame, 1.0, false, &prefs, t) {
                opened += 1;
            }
        }
        assert!(opened > 0, "speech above threshold should open the gate");
        pipeline.finish_at(10_700);

        let snap = recorder.snapshot_at(11_100).expect("snapshot");
        let track_names: Vec<&str> = snap.audio.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(track_names, vec!["42007:voice"]);
        assert!(snap.speaking_users.contains(&user_id));
        assert!(
            snap.speaking_timeline.len() >= 2,
            "speaking start and stop transitions recorded"
        );
    }

    #[test]
    fn muted_and_unheld_ptt_produce_no_voice_track_or_participant() {
        let recorder = dc_clips::standalone();
        recorder.configure(true, 30_000);
        recorder.announce_source(dc_clips::SourceInfo {
            name: "Muted Game".into(),
            application_id: None,
        });
        let tap = recorder.attach();

        let prefs = ProcessingPrefs::new();
        prefs.set_suppression(Suppression::None);
        prefs.set_echo_cancellation(false);
        prefs.set_automatic_gain_control(false);
        prefs.set_auto_threshold(false);
        prefs.set_threshold_db(-50.0);

        let user_id = 77_001u64;
        let mut pipeline = ClipMicPipeline::new(user_id, recorder);
        keyframe_at(&tap, 20_000, 0);
        keyframe_at(&tap, 21_000, 90_000);

        // Muted: loud speech is never recorded.
        let mut phase = 0.0f32;
        for step in 0..10u64 {
            let frame = voiced_frame(&mut phase, 0.5);
            assert!(!pipeline.push_raw_frame_at(frame, 1.0, true, &prefs, 20_100 + step * 20));
        }

        // Push-to-talk enabled but not held: loud speech is never recorded.
        prefs.set_push_to_talk(true);
        prefs.set_push_to_talk_held(false);
        for step in 0..10u64 {
            let frame = voiced_frame(&mut phase, 0.5);
            assert!(!pipeline.push_raw_frame_at(frame, 1.0, false, &prefs, 20_400 + step * 20));
        }

        let snap = recorder.snapshot_at(21_100).expect("snapshot");
        assert!(
            snap.audio.is_empty(),
            "no voice track should be created when muted or PTT is not held"
        );
        assert!(snap.speaking_users.is_empty());
        assert!(snap.speaking_timeline.is_empty());

        // Holding PTT records immediately; releasing closes speaking.
        prefs.set_push_to_talk_held(true);
        prefs.set_push_to_talk_delay_ms(0);
        assert!(pipeline.push_raw_frame_at(
            voiced_frame(&mut phase, 0.4),
            1.0,
            false,
            &prefs,
            20_700
        ));
        prefs.set_push_to_talk_held(false);
        assert!(!pipeline.push_raw_frame_at(
            voiced_frame(&mut phase, 0.4),
            1.0,
            false,
            &prefs,
            20_720
        ));
        let snap2 = recorder.snapshot_at(21_100).expect("snapshot with ptt");
        assert_eq!(snap2.audio.len(), 1);
        assert_eq!(snap2.audio[0].name, "77001:voice");
        assert_eq!(snap2.speaking_users, vec![user_id]);
    }

    #[test]
    fn immediate_mute_closes_active_speaking_and_stops_recording() {
        let recorder = dc_clips::standalone();
        recorder.configure(true, 30_000);
        let tap = recorder.attach();
        keyframe_at(&tap, 30_000, 0);
        keyframe_at(&tap, 31_000, 90_000);

        let prefs = ProcessingPrefs::new();
        prefs.set_suppression(Suppression::None);
        prefs.set_echo_cancellation(false);
        prefs.set_automatic_gain_control(false);
        prefs.set_auto_threshold(false);
        prefs.set_threshold_db(-50.0);

        let user_id = 88_002u64;
        let mut pipeline = ClipMicPipeline::new(user_id, recorder);
        let mut phase = 0.0f32;
        assert!(pipeline.push_raw_frame_at(
            voiced_frame(&mut phase, 0.5),
            1.0,
            false,
            &prefs,
            30_200
        ));
        // Muting mid-speech closes speaking at once and drops subsequent frames.
        pipeline.set_muted_at(true, 30_210);
        assert!(!pipeline.push_raw_frame_at(
            voiced_frame(&mut phase, 0.5),
            1.0,
            true,
            &prefs,
            30_220
        ));

        let snap = recorder.snapshot_at(31_100).expect("snapshot");
        assert_eq!(snap.speaking_timeline.len(), 2);
        assert_eq!(snap.speaking_timeline[0]["timestamp"], 30_200);
        assert_eq!(snap.speaking_timeline[0]["signal"]["speakingFlags"], 1);
        assert_eq!(snap.speaking_timeline[1]["timestamp"], 30_210);
        assert_eq!(snap.speaking_timeline[1]["signal"]["speakingFlags"], 0);
    }

    #[test]
    fn voice_and_game_audio_stay_aligned_in_saved_mp4() {
        let recorder = dc_clips::standalone();
        recorder.configure(true, 30_000);
        recorder.announce_source(dc_clips::SourceInfo {
            name: "Sync Game".into(),
            application_id: None,
        });
        let tap = recorder.attach();
        keyframe_at(&tap, 50_000, 0);
        keyframe_at(&tap, 52_000, 180_000);

        let prefs = ProcessingPrefs::new();
        prefs.set_suppression(Suppression::None);
        prefs.set_echo_cancellation(false);
        prefs.set_automatic_gain_control(false);
        prefs.set_push_to_talk(true);
        prefs.set_push_to_talk_delay_ms(0);

        let user_id = 55_123u64;
        let mut pipeline = ClipMicPipeline::new(user_id, recorder);
        let mut game_phase = 0.0f32;
        let mut voice_phase = 0.0f32;

        // Game audio runs continuously for 2 s; a loud burst happens at [1.0 s, 1.4 s] in BOTH game and mic.
        for step in 0..100u64 {
            let t = 50_020 + step * 20;
            let burst = (50..70).contains(&step);
            let game_level = if burst { 0.45 } else { 0.01 };
            let mut stereo = [0.0f32; 1920];
            for pair in stereo.as_chunks_mut::<2>().0 {
                game_phase += std::f32::consts::TAU * 440.0 / 48_000.0;
                let s = game_phase.sin() * game_level;
                *pair = [s, s];
            }
            tap.push_audio_at(dc_clips::Track::Application, &stereo, t);

            prefs.set_push_to_talk_held(burst);
            let mic_frame = voiced_frame(&mut voice_phase, if burst { 0.45 } else { 0.0 });
            pipeline.push_raw_frame_at(mic_frame, 1.0, false, &prefs, t);
        }

        let snap = recorder.snapshot_at(52_100).expect("snapshot");
        let dir = std::env::temp_dir().join(format!(
            "gravecord-clip-mic-sync-{}",
            std::process::id()
        ));
        let path = dir.join("sync.mp4");
        let mut meta = dc_clips::ClipMetadata::new_manual(
            "sync-1".into(),
            52_100,
            "Sync Game".into(),
            vec![user_id.to_string()],
        );
        snap.write(&path, &mut meta).expect("write mp4");
        let bytes = std::fs::read(&path).expect("read mp4");
        let _ = std::fs::remove_dir_all(&dir);

        let parsed =
            dc_clips::mp4::read_clip(&mut std::io::Cursor::new(&bytes)).expect("parse mp4");
        let app = parsed
            .audio
            .iter()
            .find(|t| t.name == "application")
            .expect("application track");
        let voice = parsed
            .audio
            .iter()
            .find(|t| t.name == "55123:voice")
            .expect("user voice track");
        let app_pcm = dc_clips::audio::decode_track_mono(app.channels, app.pre_skip, &app.packets);
        let voice_pcm =
            dc_clips::audio::decode_track_mono(voice.channels, voice.pre_skip, &voice.packets);

        let first_loud_ms = |pcm: &[f32], thresh: f32| -> Option<usize> {
            pcm.chunks(960)
                .enumerate()
                .find(|(_, c)| c.iter().any(|s| s.abs() > thresh))
                .map(|(i, _)| i * 20)
        };
        let app_start = first_loud_ms(&app_pcm, 0.15).expect("game burst");
        let voice_start = first_loud_ms(&voice_pcm, 0.15).expect("voice burst");
        assert!(
            app_start.abs_diff(voice_start) <= 40,
            "voice ({voice_start} ms) and game sound ({app_start} ms) should stay in sync"
        );
    }

    #[test]
    fn cpu_time_benchmark_measurement_for_processing_path() {
        // Processes 50 frames (1 second of audio) with standard voice settings (Standard NS + AEC + AGC + VAD)
        // so tests also exercise the full processing stack and can report wall/CPU cost per second.
        let recorder = dc_clips::standalone();
        recorder.configure(true, 30_000);
        let tap = recorder.attach();
        keyframe_at(&tap, 60_000, 0);
        keyframe_at(&tap, 62_000, 180_000);

        let prefs = ProcessingPrefs::new();
        prefs.set_suppression(Suppression::Standard);
        prefs.set_echo_cancellation(true);
        prefs.set_automatic_gain_control(true);
        prefs.set_auto_threshold(true);

        let mut pipeline = ClipMicPipeline::new(99_001, recorder);
        let mut phase = 0.0f32;
        let frames: Vec<Frame> = (0..50).map(|_| voiced_frame(&mut phase, 0.35)).collect();
        let started = Instant::now();
        for (i, frame) in frames.into_iter().enumerate() {
            pipeline.push_raw_frame_at(frame, 1.0, false, &prefs, 60_020 + i as u64 * 20);
        }
        let elapsed = started.elapsed();
        println!("clip_mic 1s standard+aec+agc+vad elapsed: {elapsed:?}");
        // 1 second of 48 kHz audio must process well under real time.
        assert!(
            elapsed < Duration::from_secs(1),
            "1 s of audio took {elapsed:?}"
        );
    }

    #[test]
    fn input_gain_scales_signal_and_autoclip_receives_voice_samples() {
        let recorder = dc_clips::standalone();
        recorder.configure(true, 30_000);
        recorder.set_autoclip_enabled(true);
        let tap = recorder.attach();
        keyframe_at(&tap, 70_000, 0);
        keyframe_at(&tap, 92_000, 1_980_000);

        let prefs = ProcessingPrefs::new();
        prefs.set_suppression(Suppression::None);
        prefs.set_echo_cancellation(false);
        prefs.set_automatic_gain_control(false);
        prefs.set_auto_threshold(false);
        prefs.set_threshold_db(-50.0);

        let user_id = 33_333u64;
        let mut pipeline = ClipMicPipeline::new(user_id, recorder);
        let mut phase = 0.0f32;

        // Zero input gain silences loud speech so it stays below the manual threshold.
        for step in 0..10u64 {
            let t = 70_020 + step * 20;
            assert!(!pipeline.push_raw_frame_at(
                voiced_frame(&mut phase, 0.5),
                0.0,
                false,
                &prefs,
                t
            ));
        }

        // 5 s of normal speech baseline, then 2 s shouting spike; poll after 10 s post-trigger delay.
        for step in 0..250u64 {
            let t = 71_000 + step * 20;
            pipeline.push_raw_frame_at(voiced_frame(&mut phase, 0.04), 1.0, false, &prefs, t);
        }
        for step in 0..100u64 {
            let t = 76_000 + step * 20;
            pipeline.push_raw_frame_at(voiced_frame(&mut phase, 0.35), 1.0, false, &prefs, t);
        }
        let trigger = recorder
            .take_due_autoclip_at(90_000)
            .expect("shouting through clip mic pipeline should trigger auto clip");
        assert_eq!(trigger.kind, dc_clips::SignalKind::Shouting);
    }
}
