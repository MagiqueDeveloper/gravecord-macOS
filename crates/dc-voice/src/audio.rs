//! The chosen (or default) microphone and speaker through cpal, at the user panel's volumes. Device callbacks only touch preallocated
//! lock-free rings; a worker thread moves 20 ms 48 kHz frames (mono from the microphone, stereo to the speaker, so a
//! watched stream keeps its two channels) between those rings and the voice loop's bounded channels, and reopens
//! devices that fail.
//!
//! Adapted from Serein `crates/discord-voice/src/audio.rs` (`Gate`, `Streams::open`,
//! `input_config`, `input_stream`, `output_stream`, `Capture`, `Playback`) and
//! `crates/platform/src/audio.rs` (`output_config`), MIT OR Apache-2.0. Dropped: echo
//! cancellation, noise suppression, input gate, the
//! microphone preview, macOS permission prompts, PulseAudio buffer sizing and diagnostics.
use crate::capture::Captured;
use crate::playout::{CallPlayout, PlayoutReader};
use crate::{Frame, Stereo};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

/// The user panel's device and volume choices (`MediaEngineStore`'s input/output device and volumes). Devices are
/// named as cpal names them; `None` follows the system default. Volumes are linear gains: input 0..1 (100 % at
/// the slider's end), output 0..2 (the slider's middle is 100 %).
pub struct Prefs {
    input: Mutex<Option<String>>,
    output: Mutex<Option<String>>,
    input_gain: AtomicU32,
    output_gain: AtomicU32,
    /// Bumped when a device changes, so the worker reopens its streams.
    pub(crate) generation: AtomicU64,
    /// Bumped only when the input device changes, so input-only workers ignore speaker changes.
    pub(crate) input_generation: AtomicU64,
    /// Echo cancellation, Reduce Room Echo and Noise Suppression, read by the worker before every frame.
    pub processing: crate::process::ProcessingPrefs,
    /// `bypassSystemInputProcessing`: open the microphone without the processing of Windows and its driver.
    bypass_processing: AtomicBool,
    /// `qos`: mark the voice UDP packets high priority.
    qos: AtomicBool,
    /// `inputDetected` of the call's microphone: 0 unknown, 1 input, 2 silence.
    input_detected: AtomicU8,
    input_detected_this_connection: AtomicBool,
    /// Diagnostic Audio Recording: the folder the last five minutes are written to, while it is on.
    recording: Mutex<Option<PathBuf>>,
    recording_generation: AtomicU64,
    /// A recorder holds audio the worker has yet to write.
    recorder_alive: AtomicBool,
    /// What `set_attenuation` last handed to the Windows session attenuator: percent, while we speak, while others do.
    attenuation: Mutex<(u8, bool, bool)>,
}

pub fn prefs() -> &'static Prefs {
    static PREFS: OnceLock<Prefs> = OnceLock::new();
    PREFS.get_or_init(Prefs::new)
}

impl Prefs {
    fn new() -> Self {
        Self {
            input: Mutex::new(None),
            output: Mutex::new(None),
            input_gain: AtomicU32::new(1.0f32.to_bits()),
            output_gain: AtomicU32::new(1.0f32.to_bits()),
            generation: AtomicU64::new(0),
            input_generation: AtomicU64::new(0),
            processing: crate::process::ProcessingPrefs::new(),
            bypass_processing: AtomicBool::new(true),
            qos: AtomicBool::new(false),
            input_detected: AtomicU8::new(0),
            input_detected_this_connection: AtomicBool::new(false),
            recording: Mutex::new(None),
            recording_generation: AtomicU64::new(0),
            recorder_alive: AtomicBool::new(false),
            attenuation: Mutex::new((0, false, false)),
        }
    }
    pub fn input_device(&self) -> Option<String> {
        self.input.lock().ok().and_then(|device| device.clone())
    }
    pub fn output_device(&self) -> Option<String> {
        self.output.lock().ok().and_then(|device| device.clone())
    }
    pub fn set_input_device(&self, device: Option<String>) {
        if let Ok(mut slot) = self.input.lock() {
            *slot = device;
        }
        self.input_generation.fetch_add(1, Ordering::AcqRel);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
    pub fn bypass_processing(&self) -> bool {
        self.bypass_processing.load(Ordering::Acquire)
    }
    /// "Bypass System Audio Input Processing" (`setAudioInputBypassSystemProcessing`): an open microphone is opened
    /// again when it changes. Windows only; elsewhere it does nothing.
    pub fn set_bypass_processing(&self, on: bool) {
        if self.bypass_processing.swap(on, Ordering::AcqRel) != on && cfg!(windows) {
            self.input_generation.fetch_add(1, Ordering::AcqRel);
            self.generation.fetch_add(1, Ordering::AcqRel);
        }
    }
    pub fn set_output_device(&self, device: Option<String>) {
        if let Ok(mut slot) = self.output.lock() {
            *slot = device;
        }
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
    /// One line of what the engine holds now: devices, gains, processing, push to talk, attenuation, QoS and the
    /// recording. For the harness, which proves a setting reached the engine and not only the page.
    pub fn engine_report(&self) -> String {
        let p = &self.processing;
        let attenuation = self
            .attenuation
            .lock()
            .map(|slot| *slot)
            .unwrap_or_default();
        format!(
            "input_device={:?} output_device={:?} input_gain={:.3} output_gain={:.3} suppression={:?} echo={} room_echo={} agc={} ptt={} ptt_delay_ms={} threshold_db={:.1} auto_threshold={} advanced_vad={} attenuation={}%/self={}/others={} qos={} recording={}",
            self.input_device(),
            self.output_device(),
            self.input_gain(),
            self.output_gain(),
            p.suppression(),
            p.echo_cancellation(),
            p.room_echo(),
            p.automatic_gain_control(),
            p.push_to_talk(),
            p.push_to_talk_delay_ms(),
            p.threshold_db(),
            p.auto_threshold(),
            p.advanced_voice_activity(),
            attenuation.0,
            attenuation.1,
            attenuation.2,
            self.qos(),
            self.recording.lock().map(|r| r.is_some()).unwrap_or(false),
        )
    }
    pub fn qos(&self) -> bool {
        self.qos.load(Ordering::Acquire)
    }
    /// Takes effect on the running call within a tick, and on every later one.
    pub fn set_qos(&self, on: bool) {
        self.qos.store(on, Ordering::Release);
    }
    /// `setAttenuation(percent, self, others)`: other applications' audio is lowered by `percent` (0 disables) while
    /// this client (`on_self`) or anyone else (`on_others`) speaks. Windows only; elsewhere it does nothing.
    pub fn set_attenuation(&self, percent: u8, on_self: bool, on_others: bool) {
        if let Ok(mut slot) = self.attenuation.lock() {
            *slot = (percent.min(100), on_self, on_others);
        }
        dc_winaudio::attenuation().configure(dc_winaudio::Settings {
            percent: percent.min(100),
            on_self,
            on_others,
        });
    }
    /// Where the journal of lowered sessions is kept, so a killed run can be put right at the next start.
    pub fn set_attenuation_journal(&self, path: Option<PathBuf>) {
        dc_winaudio::attenuation().set_journal(path);
    }
    /// `getInputDetected()`: None until the watcher has confirmed input or silence.
    pub fn input_detected(&self) -> Option<bool> {
        match self.input_detected.load(Ordering::Acquire) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        }
    }
    /// `getInputDetectedThisConnection()`.
    pub fn input_detected_this_connection(&self) -> bool {
        self.input_detected_this_connection.load(Ordering::Acquire)
    }
    fn store_input(&self, detected: Option<bool>, this_connection: bool) {
        self.input_detected.store(
            match detected {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            },
            Ordering::Release,
        );
        self.input_detected_this_connection
            .store(this_connection, Ordering::Release);
    }
    /// Diagnostic Audio Recording: `Some(folder)` keeps the last five minutes of a call and writes WAV files there
    /// when the recording ends; `None` ends it.
    pub fn set_recording(&self, folder: Option<PathBuf>) {
        if let Ok(mut slot) = self.recording.lock() {
            *slot = folder;
        }
        self.recording_generation.fetch_add(1, Ordering::AcqRel);
    }
    /// Ends the recording and waits (a few seconds at most) for the worker to write it: at quit, where the process
    /// would otherwise end with the last five minutes still in memory.
    pub(crate) fn flush_recording(&self) {
        if !self.recorder_alive.load(Ordering::Acquire) {
            return;
        }
        self.set_recording(None);
        let give_up = Instant::now() + Duration::from_secs(5);
        while self.recorder_alive.load(Ordering::Acquire) && Instant::now() < give_up {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn recording_folder(&self) -> Option<PathBuf> {
        self.recording.lock().ok().and_then(|slot| slot.clone())
    }
    pub fn input_gain(&self) -> f32 {
        f32::from_bits(self.input_gain.load(Ordering::Relaxed))
    }
    pub fn output_gain(&self) -> f32 {
        f32::from_bits(self.output_gain.load(Ordering::Relaxed))
    }
    pub fn set_input_gain(&self, gain: f32) {
        self.input_gain
            .store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }
    pub fn set_output_gain(&self, gain: f32) {
        self.output_gain
            .store(gain.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }
}

/// A PulseAudio stream gets 20 ms buffers: the server's default ones add a second or more of latency, and put the
/// echo canceller's reference out of step with what is heard (as Serein found). Every output stream takes them, not
/// only the call's: a video's sound, a voice message and the app's sounds would otherwise start, pause and change
/// volume a second or more late. Other hosts keep theirs.
pub(crate) fn pulse_buffer(host: &cpal::Host, config: cpal::StreamConfig) -> cpal::StreamConfig {
    #[cfg(target_os = "linux")]
    if host.id() == cpal::HostId::PulseAudio {
        return cpal::StreamConfig {
            buffer_size: cpal::BufferSize::Fixed(config.sample_rate / 50),
            ..config
        };
    }
    let _ = host;
    config
}

/// Reads from the host the device lists come from. On Linux it is made once: a PulseAudio host opens a server
/// connection and a thread, and the lists are read every two seconds (`devices.rs`). Elsewhere each read makes its own,
/// as before (a WASAPI enumerator belongs to the thread that made it).
fn with_listing_host<R>(read: impl FnOnce(&cpal::Host) -> R) -> R {
    #[cfg(target_os = "linux")]
    {
        static HOST: std::sync::OnceLock<cpal::Host> = std::sync::OnceLock::new();
        read(HOST.get_or_init(cpal::default_host))
    }
    #[cfg(not(target_os = "linux"))]
    {
        read(&cpal::default_host())
    }
}

/// The system's microphones and speakers by name, and the default ones.
pub fn input_devices() -> Vec<String> {
    with_listing_host(|host| {
        host.input_devices()
            .map(|devices| devices.map(|device| device.to_string()).collect())
            .unwrap_or_default()
    })
}
pub fn output_devices() -> Vec<String> {
    with_listing_host(|host| {
        host.output_devices()
            .map(|devices| devices.map(|device| device.to_string()).collect())
            .unwrap_or_default()
    })
}
pub fn default_input_device() -> Option<String> {
    with_listing_host(|host| host.default_input_device().map(|device| device.to_string()))
}
pub fn default_output_device() -> Option<String> {
    with_listing_host(|host| {
        host.default_output_device()
            .map(|device| device.to_string())
    })
}

pub(crate) fn id_of(device: &cpal::Device) -> Option<String> {
    device.id().ok().map(|id| id.id().to_owned())
}
pub(crate) fn default_input_id() -> Option<String> {
    with_listing_host(|host| host.default_input_device().as_ref().and_then(id_of))
}
pub(crate) fn default_output_id() -> Option<String> {
    with_listing_host(|host| host.default_output_device().as_ref().and_then(id_of))
}

/// The chosen device, or the default when none is chosen or it is gone.
pub(crate) fn pick(
    devices: Option<impl Iterator<Item = cpal::Device>>,
    wanted: Option<String>,
) -> Option<cpal::Device> {
    let wanted = wanted?;
    devices?.find(|device| device.to_string() == wanted)
}

/// Why a device was opened, for the log: the one picked in settings, the system's default, or the default because the
/// picked one is not there.
fn picked_as(wanted: Option<&str>, opened: &str) -> &'static str {
    match wanted {
        None => "default",
        Some(name) if name == opened => "chosen",
        Some(_) => "default, the chosen one is missing",
    }
}

/// Writes down which kind of device a call opened (a Bluetooth headset, a built-in microphone) and why, without its
/// name.
fn report_opened(
    what: &'static str,
    wanted: Option<String>,
    device: &cpal::Device,
    rate: u32,
    channels: usize,
) {
    let (kind, interface) = device
        .description()
        .map(|about| {
            (
                format!("{:?}", about.device_type()),
                format!("{:?}", about.interface_type()),
            )
        })
        .unwrap_or_default();
    debug!(
        rate,
        channels,
        picked = picked_as(wanted.as_deref(), &device.to_string()),
        kind,
        interface,
        "{what}"
    );
}

/// Frames buffered in each device ring: 160 ms.
const RING: usize = 8;
const RECOVERY_DELAY: Duration = Duration::from_millis(250);
const RETRY_DELAY: Duration = Duration::from_secs(1);
const INPUT_RETRY_DELAY: Duration = Duration::from_secs(2);
/// A picked speaker that is there but does not open is tried again after this, then after twice as long each time.
const CHOSEN_RETRY_DELAY: Duration = Duration::from_secs(5);
const CHOSEN_RETRY_MAX: Duration = Duration::from_secs(300);
/// An open stream that asks for and brings no sound for this long is dead: some devices go away without an error.
const STALL: Duration = Duration::from_secs(3);
const STALL_MAX: Duration = Duration::from_secs(60);

/// The device a stream was opened on, to tell when it belongs on another one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct OpenedOn {
    /// It is the one picked in settings, not the default in its place.
    chosen: bool,
    /// The default's id when it was opened. `None` for a picked device, and for a stream that follows the default by
    /// itself.
    default_id: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Move {
    Stay,
    /// The default is another device now, or the picked one is gone.
    Reopen,
    /// The picked device is there, and the stream is on the default.
    TryChosen,
}

impl OpenedOn {
    fn default_device(device: &cpal::Device) -> Self {
        Self {
            chosen: false,
            default_id: id_of(device),
        }
    }

    /// Where the stream belongs among the system's devices (`names`, and the default's id) with `wanted` picked.
    fn belongs(&self, wanted: Option<&str>, names: &[String], default_id: Option<&str>) -> Move {
        let there = wanted.is_some_and(|wanted| names.iter().any(|name| name == wanted));
        match (self.chosen, there) {
            (true, true) => Move::Stay,
            // No devices at all is a list that could not be read, or nothing to change over to.
            (true, false) if names.is_empty() => Move::Stay,
            (true, false) => Move::Reopen,
            (false, true) => Move::TryChosen,
            (false, false) => match (self.default_id.as_deref(), default_id) {
                (Some(opened), Some(now)) if opened != now => Move::Reopen,
                _ => Move::Stay,
            },
        }
    }
}

/// When an open stream looks at the system's devices again: after each change of them, and while a picked device waits
/// to open.
pub(crate) struct Follow {
    seen: u64,
    try_at: Option<Instant>,
    wait: Duration,
}

impl Follow {
    pub(crate) fn new() -> Self {
        Self {
            seen: crate::devices::changes(),
            try_at: None,
            wait: CHOSEN_RETRY_DELAY,
        }
    }

    fn due(&mut self, changes: u64, now: Instant) -> bool {
        if changes != self.seen {
            self.seen = changes;
            self.settle();
            return true;
        }
        self.try_at.is_some_and(|at| now >= at)
    }

    fn put_off(&mut self, now: Instant) {
        self.try_at = Some(now + self.wait);
        self.wait = (self.wait * 2).min(CHOSEN_RETRY_MAX);
    }

    fn settle(&mut self) {
        self.try_at = None;
        self.wait = CHOSEN_RETRY_DELAY;
    }

    /// Whether an open microphone belongs on another device now.
    pub(crate) fn input_moved(&mut self, on: &OpenedOn, now: Instant) -> bool {
        self.due(crate::devices::changes(), now)
            && crate::devices::kept().is_some_and(|list| {
                let wanted = prefs().input_device();
                on.belongs(wanted.as_deref(), &list.inputs, list.default_input_id.as_deref())
                    != Move::Stay
            })
    }
}

/// Tells a dead stream by its device callback, which counts its calls.
pub(crate) struct Beat {
    seen: u64,
    since: Instant,
    checked: Instant,
    limit: Duration,
}

impl Beat {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            seen: 0,
            since: now,
            checked: now,
            limit: STALL,
        }
    }

    /// The stream was opened just now.
    fn opened(&mut self, now: Instant) {
        self.since = now;
        self.checked = now;
    }

    /// Whether the open stream has made no call for too long. Said once; each time in a row it takes twice as long.
    pub(crate) fn stalled(&mut self, calls: u64, now: Instant) -> bool {
        // This thread stood still too (the PC slept): that says nothing about the device.
        let paused = now.saturating_duration_since(self.checked) > Duration::from_millis(500);
        self.checked = now;
        if calls != self.seen {
            self.seen = calls;
            self.since = now;
            self.limit = STALL;
            return false;
        }
        if paused {
            self.since = now;
        }
        if now.saturating_duration_since(self.since) < self.limit {
            return false;
        }
        self.since = now;
        self.limit = (self.limit * 2).min(STALL_MAX);
        true
    }
}

#[derive(Default)]
pub(crate) struct Gate {
    /// The call is secured; otherwise both directions stay silent.
    ready: AtomicBool,
    muted: AtomicBool,
    deafened: AtomicBool,
    stopped: AtomicBool,
    output_failed: AtomicBool,
    input_failed: AtomicBool,
    /// The calls each device made for sound.
    output_beats: AtomicU64,
    input_beats: AtomicU64,
    /// Bumped when the microphone gate changes; capture drops partial PCM.
    capture_generation: AtomicU64,
    /// Bumped when the speaker gate changes; playback drops queued audio.
    playback_generation: AtomicU64,
    /// Active in-call Mic Test loopback; lets capture/playback run locally without remote transmission.
    loopback: AtomicBool,
    /// Where the microphone's sound is copied to for the clips' voice command, also while muted.
    command: Option<&'static crate::clip_command::Tap>,
}
impl Gate {
    fn capture(&self) -> bool {
        self.ready.load(Ordering::Acquire)
            && !self.muted.load(Ordering::Acquire)
            && !self.stopped.load(Ordering::Acquire)
    }
    fn loopback(&self) -> bool {
        self.loopback.load(Ordering::Acquire) && !self.stopped.load(Ordering::Acquire)
    }
    fn capturing(&self) -> bool {
        self.capture() || self.loopback()
    }
    fn playback(&self) -> bool {
        self.ready.load(Ordering::Acquire)
            && !self.deafened.load(Ordering::Acquire)
            && !self.stopped.load(Ordering::Acquire)
    }
}

enum PlaybackDriver {
    Call {
        playout: Arc<CallPlayout>,
        render_tap: Option<rtrb::Consumer<Frame>>,
        loopback_send: Option<rtrb::Producer<Stereo>>,
        headless_next: Instant,
    },
    Preview {
        playback: mpsc::Receiver<Stereo>,
    },
}

/// Owns the device worker; dropping it stops the worker and closes both devices.
pub(crate) struct Audio {
    gate: Arc<Gate>,
    thread: std::thread::Thread,
}
impl Audio {
    /// Starts call audio: `capture` receives processed microphone frames while speaker playback pulls directly from
    /// `playout` inside the device callback.
    pub fn start(
        capture: mpsc::SyncSender<Captured>,
        playout: Arc<CallPlayout>,
    ) -> Result<Self, &'static str> {
        let gate = Arc::new(Gate {
            command: Some(&crate::clip_command::TAP),
            ..Gate::default()
        });
        let worker = gate.clone();
        prefs().store_input(None, false);
        let driver = PlaybackDriver::Call {
            playout,
            render_tap: None,
            loopback_send: None,
            headless_next: Instant::now(),
        };
        let thread = std::thread::Builder::new()
            .name("dc-voice-audio".into())
            .spawn(move || run(&worker, &capture, driver, true))
            .map_err(|_| "Could not start audio device worker")?;
        Ok(Self {
            gate,
            thread: thread.thread().clone(),
        })
    }
    /// Starts the microphone preview (loopback mic test): channel-fed loopback, no call input watcher or recorder.
    pub(crate) fn start_preview(
        capture: mpsc::SyncSender<Captured>,
        playback: mpsc::Receiver<Stereo>,
    ) -> Result<Self, &'static str> {
        let gate = Arc::new(Gate::default());
        let worker = gate.clone();
        let driver = PlaybackDriver::Preview { playback };
        let thread = std::thread::Builder::new()
            .name("dc-voice-audio".into())
            .spawn(move || run(&worker, &capture, driver, false))
            .map_err(|_| "Could not start audio device worker")?;
        Ok(Self {
            gate,
            thread: thread.thread().clone(),
        })
    }
    /// The call simulator's devices (`sim` feature): no device opens. The "microphone" sends the tone of the session's
    /// plan (or nothing) through the same gate a real one passes, the "speaker" pulls 20 ms frames from `playout`
    /// every 20 ms independently of the network loop and measures them.
    #[cfg(feature = "sim")]
    pub(crate) fn start_simulated(
        capture: mpsc::SyncSender<Captured>,
        playout: Arc<CallPlayout>,
        session: String,
    ) -> Result<Self, &'static str> {
        let gate = Arc::new(Gate::default());
        let worker = gate.clone();
        let thread = std::thread::Builder::new()
            .name("dc-voice-sim-audio".into())
            .spawn(move || run_simulated(&worker, &capture, &playout, &session))
            .map_err(|_| "Could not start the simulated audio worker")?;
        Ok(Self {
            gate,
            thread: thread.thread().clone(),
        })
    }
    pub fn set_ready(&self, ready: bool) {
        if self.gate.ready.swap(ready, Ordering::AcqRel) != ready {
            self.gate.capture_generation.fetch_add(1, Ordering::AcqRel);
            self.gate.playback_generation.fetch_add(1, Ordering::AcqRel);
            self.thread.unpark();
        }
    }
    /// Idempotent. Each gate only invalidates its own direction.
    pub fn set_controls(&self, muted: bool, deafened: bool) {
        let muted = muted || deafened;
        if self.gate.muted.swap(muted, Ordering::AcqRel) != muted {
            self.gate.capture_generation.fetch_add(1, Ordering::AcqRel);
        }
        if self.gate.deafened.swap(deafened, Ordering::AcqRel) != deafened {
            self.gate.playback_generation.fetch_add(1, Ordering::AcqRel);
        }
    }
    pub fn set_loopback(&self, loopback: bool) {
        if self.gate.loopback.swap(loopback, Ordering::AcqRel) != loopback {
            self.gate.capture_generation.fetch_add(1, Ordering::AcqRel);
            self.gate.playback_generation.fetch_add(1, Ordering::AcqRel);
            self.thread.unpark();
        }
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        self.gate.stopped.store(true, Ordering::Release);
        self.gate.ready.store(false, Ordering::Release);
        self.thread.unpark();
    }
}

fn run(
    gate: &Arc<Gate>,
    capture: &mpsc::SyncSender<Captured>,
    mut driver: PlaybackDriver,
    call: bool,
) {
    #[cfg(target_os = "macos")]
    let _ = crate::devices::watch();
    let mut streams: Option<Streams> = None;
    let mut open_at = Instant::now();
    let mut output_retry_at = Instant::now();
    let mut input_retry_at = Instant::now();
    let mut devices = prefs().generation.load(Ordering::Acquire);
    let mut input_devices = prefs().input_generation.load(Ordering::Acquire);
    let (mut follow_output, mut follow_input) = (Follow::new(), Follow::new());
    let (mut output_beat, mut input_beat) = (Beat::new(open_at), Beat::new(open_at));
    // Every second try in a row that fails leaves the picked speaker out: one that is there but does not open (a
    // Bluetooth headset still connecting) must not keep the call silent.
    let mut failures = 0u32;
    // Echo cancellation and noise suppression run here, between the device rings and the voice loop.
    // The worker hands frames to the voice loop every 5 ms: on a high-resolution timer, since `park_timeout` waits
    // out the 15.6 ms Windows tick, and out of power throttling while a game is in front (as the media clock is).
    let waiter = dc_media::throttle::Waiter::new();
    let _audio_prio = dc_media::throttle::AudioPriority::acquire();
    let mut processor = crate::process::Processor::new();
    // What goes out: voice activity or push to talk, and the level for the meters.
    let mut voice = crate::gate::Gate::new();
    let mut capturing = false;
    // Whether the microphone delivers input at all, and the last five minutes for Diagnostic Audio Recording. Both
    // belong to a call, not to the settings page's preview.
    let mut watcher = crate::input_watch::InputWatcher::new();
    let mut recorder: Option<crate::recorder::Recorder> = None;
    let mut recording_generation = u64::MAX;
    // Every five seconds the debug log gets how many microphone frames came and how loud, and how many were played.
    let mut tally_at = Instant::now() + Duration::from_secs(5);
    let (mut captured, mut played, mut loudest) = (0u32, 0u32, 0f32);
    let mut send = SendTally::default();
    // A live call keeps its place while a device is away: failures reopen, never end the call.
    while !gate.stopped.load(Ordering::Acquire) {
        let now = Instant::now();
        // A device picked in the user panel reopens both streams on it.
        let chosen = prefs().generation.load(Ordering::Acquire);
        if chosen != devices {
            devices = chosen;
            input_devices = prefs().input_generation.load(Ordering::Acquire);
            streams = None;
            open_at = now;
            failures = 0;
            follow_output.settle();
        }
        let mut reopen_output = false;
        if let Some(active) = &streams
            && active.output_stream.is_some()
            && follow_output.due(crate::devices::changes(), now)
            && let Some(list) = crate::devices::kept()
        {
            let wanted = prefs().output_device();
            let default_id = list.default_output_id.as_deref();
            let reopen = match active
                .output_on
                .belongs(wanted.as_deref(), &list.outputs, default_id)
            {
                Move::Stay => {
                    follow_output.settle();
                    false
                }
                Move::Reopen => true,
                Move::TryChosen => {
                    let opens = pick(active.host.output_devices().ok(), wanted)
                        .is_some_and(|device| output_config(&device).is_ok());
                    if !opens {
                        follow_output.put_off(now);
                    }
                    opens
                }
            };
            if reopen {
                debug!("voice speaker changed");
                reopen_output = true;
                failures = 0;
            }
        }
        let failed = gate.output_failed.swap(false, Ordering::AcqRel);
        if let Some(active) = &mut streams
            && active.output_stream.is_some()
            && (reopen_output || failed || output_beat.stalled(gate.output_beats.load(Ordering::Relaxed), now))
        {
            let retry = if failed { now + RECOVERY_DELAY } else { now };
            if cfg!(target_os = "macos") {
                // Keep the microphone open so Bluetooth headsets stay in HFP during speaker recovery.
                debug!("voice speaker changed or stopped; reopening speaker only");
                active.output_stream = None;
                active.output = None;
                if let PlaybackDriver::Call {
                    render_tap,
                    loopback_send,
                    headless_next,
                    ..
                } = &mut driver
                {
                    *render_tap = None;
                    *loopback_send = None;
                    *headless_next = now;
                }
                output_retry_at = retry;
            } else {
                debug!("voice speaker changed or stopped; reopening devices");
                streams = None;
                open_at = retry;
            }
        }
        if streams.is_none() && now >= open_at {
            match Streams::open(gate, &mut driver, failures.is_multiple_of(2)) {
                Ok(opened) => {
                    if opened.output_on.chosen {
                        follow_output.settle();
                    } else if failures > 0 {
                        follow_output.put_off(now);
                    }
                    failures = 0;
                    let opened_at = Instant::now();
                    output_beat.opened(opened_at);
                    input_beat.opened(opened_at);
                    streams = Some(opened);
                }
                Err(error) => {
                    failures = failures.wrapping_add(1);
                    warn!("voice audio devices unavailable: {error}");
                    open_at = now + RETRY_DELAY;
                }
            }
        }
        if call {
            let wanted = prefs().recording_generation.load(Ordering::Acquire);
            if wanted != recording_generation {
                recording_generation = wanted;
                if let Some(done) = recorder.take() {
                    done.finish();
                }
                recorder = prefs()
                    .recording_folder()
                    .map(crate::recorder::Recorder::new);
                prefs()
                    .recorder_alive
                    .store(recorder.is_some(), Ordering::Release);
            }
        }
        let Some(active) = &mut streams else {
            match &mut driver {
                PlaybackDriver::Preview { playback } => while playback.try_recv().is_ok() {},
                PlaybackDriver::Call {
                    playout,
                    headless_next,
                    ..
                } => {
                    if now >= *headless_next {
                        *headless_next = (*headless_next + Duration::from_millis(20)).max(now);
                        let mono = if let Some(frame) = playout.pull_20ms(gate.playback()) {
                            let mono = crate::to_mono(&frame);
                            if let Some(recorder) = &mut recorder {
                                recorder.record(crate::recorder::Track::Speaker, &mono);
                            }
                            played += 1;
                            mono
                        } else {
                            [0.0; 960]
                        };
                        processor.render(&mono, &prefs().processing);
                    }
                }
            }
            waiter.sleep(Duration::from_millis(10));
            continue;
        };
        if active.output_stream.is_none() && now >= output_retry_at {
            match open_output_for(&active.host, gate, &mut driver, failures.is_multiple_of(2)) {
                Ok(speaker) => {
                    if speaker.on.chosen {
                        follow_output.settle();
                    } else if failures > 0 {
                        follow_output.put_off(now);
                    }
                    failures = 0;
                    output_beat.opened(Instant::now());
                    active.output_stream = Some(speaker.stream);
                    active.output = speaker.output;
                    active.output_on = speaker.on;
                }
                Err(error) => {
                    failures = failures.wrapping_add(1);
                    warn!("voice speaker unavailable: {error}");
                    output_retry_at = now + RETRY_DELAY;
                }
            }
        }
        if active.output_stream.is_none() {
            match &mut driver {
                PlaybackDriver::Preview { playback } => while playback.try_recv().is_ok() {},
                PlaybackDriver::Call {
                    playout,
                    headless_next,
                    ..
                } => {
                    if now >= *headless_next {
                        *headless_next = (*headless_next + Duration::from_millis(20)).max(now);
                        let mono = if let Some(frame) = playout.pull_20ms(gate.playback()) {
                            let mono = crate::to_mono(&frame);
                            if let Some(recorder) = &mut recorder {
                                recorder.record(crate::recorder::Track::Speaker, &mono);
                            }
                            played += 1;
                            mono
                        } else {
                            [0.0; 960]
                        };
                        processor.render(&mono, &prefs().processing);
                    }
                }
            }
        }
        let chosen_input = prefs().input_generation.load(Ordering::Acquire);
        if chosen_input != input_devices {
            input_devices = chosen_input;
            active.input_stream = None;
            input_retry_at = now;
        }
        if gate.input_failed.swap(false, Ordering::AcqRel) && active.input_stream.is_some() {
            debug!("voice microphone stream failed; retrying");
            active.input_stream = None;
            input_retry_at = now + INPUT_RETRY_DELAY;
        }
        if active.input_stream.is_some() {
            let moved = follow_input.input_moved(&active.input_on, now);
            if moved || input_beat.stalled(gate.input_beats.load(Ordering::Relaxed), now) {
                debug!(moved, "voice microphone changed or stopped; reopening it");
                active.input_stream = None;
                input_retry_at = now;
            }
        }
        if active.input_stream.is_none() && now >= input_retry_at {
            input_retry_at = now + INPUT_RETRY_DELAY;
            match open_input(&active.host, gate) {
                Ok((stream, ring, on)) => {
                    active.input_stream = Some(stream);
                    active.input = ring;
                    active.input_on = on;
                    input_beat.opened(Instant::now());
                }
                Err(error) => debug!("voice microphone unavailable: {error}"),
            }
        }
        // The microphone opening after a gap (mute, a new call) starts the processors afresh.
        let open = gate.capturing();
        if open != capturing {
            capturing = open;
            if open {
                processor.reset();
            }
            watcher.reset();
            if call {
                prefs().store_input(None, watcher.detected_this_connection());
            }
        }
        if call && let Some(change) = watcher.tick(now) {
            prefs().store_input(Some(change), watcher.detected_this_connection());
        }
        // Drain far-end reference before capture so AEC3 always has current render frames.
        match &mut driver {
            PlaybackDriver::Call { render_tap, .. } => {
                if let Some(tap) = render_tap.as_mut() {
                    for _ in 0..RING * 2 {
                        let Ok(mono) = tap.pop() else {
                            break;
                        };
                        processor.render(&mono, &prefs().processing);
                        if let Some(recorder) = &mut recorder {
                            recorder.record(crate::recorder::Track::Speaker, &mono);
                        }
                        played += 1;
                    }
                }
            }
            PlaybackDriver::Preview { playback } => {
                if let Some(output) = active.output.as_mut() {
                    for _ in 0..RING {
                        let Ok(frame) = playback.try_recv() else {
                            break;
                        };
                        if gate.playback() {
                            // Preview playback carries only the user's own voice, never far-end echo reference.
                            if let Some(recorder) = &mut recorder {
                                let mono = crate::to_mono(&frame);
                                recorder.record(crate::recorder::Track::Speaker, &mono);
                            }
                            played += 1;
                            let _ = output.push(frame);
                        }
                    }
                }
            }
        }
        let call_loopback = match &mut driver {
            PlaybackDriver::Call {
                loopback_send: Some(send),
                ..
            } => Some(send),
            _ => None,
        };
        let mut call_loopback = call_loopback;
        for _ in 0..RING {
            let Ok(mut frame) = active.input.pop() else {
                break;
            };
            captured += 1;
            let peak = frame
                .iter()
                .fold(0f32, |peak, sample| peak.max(sample.abs()));
            loudest = loudest.max(peak);
            if call {
                watcher.frame(peak, now);
            }
            if let Some(recorder) = &mut recorder {
                recorder.record(crate::recorder::Track::Microphone, &frame);
            }
            let active_capture = gate.capture();
            let active_loopback = gate.loopback();
            let before = frame;
            let gate_open = (active_capture || active_loopback)
                && process_frame(&mut frame, &mut processor, &mut voice, &prefs().processing);
            if active_capture {
                send.frame(&before, &frame, gate_open);
            }
            if let Some(recorder) = &mut recorder {
                recorder.record(crate::recorder::Track::Sent, &frame);
            }
            if active_capture {
                // Every frame, with the gate's verdict: the voice loop paces its packets on these frames and ends a
                // spurt where the gate closes (`capture.rs`). A full channel means the loop is behind; drop rather
                // than block.
                let _ = capture.try_send(Captured {
                    frame,
                    open: gate_open,
                });
            }
            if active_loopback && let Some(send) = call_loopback.as_deref_mut() {
                // Mic Test plays what the processors made of the microphone, whatever voice activity or push to talk
                // would send: the official engine's loopback (`setLoopback`, module 31595) takes the processing
                // options only, and the input mode belongs to the call's connection (`setInputMode`).
                let _ = send.push(crate::to_stereo(&frame));
            }
        }
        if now >= tally_at {
            debug!(
                captured,
                played,
                peak = loudest,
                capturing = gate.capture(),
                playing = gate.playback(),
                "voice audio tally"
            );
            send.log(processor.take_suppressed_energy());
            (captured, played, loudest) = (0, 0, 0.0);
            tally_at = now + Duration::from_secs(5);
        }
        waiter.sleep(Duration::from_millis(5));
    }
    // The call is over: whatever the last five minutes held is written.
    if let Some(done) = recorder.take() {
        let files = done.finish();
        debug!(files = files.len(), "diagnostic audio recording written");
    }
    prefs().recorder_alive.store(false, Ordering::Release);
}

/// The simulated devices' worker: one frame each way every 20 ms of real time, while the gate is open.
#[cfg(feature = "sim")]
fn run_simulated(
    gate: &Arc<Gate>,
    capture: &mpsc::SyncSender<Captured>,
    playout: &CallPlayout,
    session: &str,
) {
    let _live = crate::sim::Live::audio();
    let plan = crate::sim::plan(session);
    let mut phase = 0.0f32;
    let mut next = Instant::now();
    while !gate.stopped.load(Ordering::Acquire) {
        if gate.capture()
            && let Some(hz) = plan.tone_hz
        {
            let frame = crate::sim::tone(hz, plan.level, &mut phase);
            if capture.try_send(Captured { frame, open: true }).is_ok() {
                crate::sim::sent(session);
            }
        }
        if let Some(frame) = playout.pull_20ms(gate.playback()) {
            crate::sim::played(session, &frame);
        }
        next += Duration::from_millis(20);
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
}

/// What the microphone chain did over the call log's five seconds, for the debug log: levels before and after the
/// processors, the gate, the denoiser's misses, boost, speech level and frames handed to the standard suppressor, and
/// the microphone frames lost before the worker got them.
#[derive(Default)]
struct SendTally {
    frames: u32,
    /// Frames of exact digital silence from the device.
    zero: u32,
    open: u32,
    /// Times the gate closed after being open.
    closes: u32,
    was_open: bool,
    /// Energy before and after the processors: over every frame, and over the frames the gate let out.
    input: f64,
    output: f64,
    open_input: f64,
    open_output: f64,
    /// The loudest frame after the processors, as a peak.
    peak: f32,
    dropped: u64,
}

fn energy(frame: &Frame) -> f64 {
    frame.iter().map(|s| f64::from(*s) * f64::from(*s)).sum()
}

fn level_db(energy: f64, frames: u32) -> f32 {
    if frames == 0 || energy <= 0.0 {
        return -100.0;
    }
    (10.0 * (energy / (f64::from(frames) * 960.0)).log10()).max(-100.0) as f32
}

impl SendTally {
    fn frame(&mut self, before: &Frame, after: &Frame, open: bool) {
        self.frames += 1;
        let input = energy(before);
        self.zero += u32::from(input == 0.0);
        self.input += input;
        self.output += energy(after);
        if open {
            self.open += 1;
            self.open_input += input;
            self.open_output += energy(after);
            self.peak = after.iter().fold(self.peak, |peak, s| peak.max(s.abs()));
        } else if self.was_open {
            self.closes += 1;
        }
        self.was_open = open;
    }

    fn log(&mut self, suppressed: f64) {
        let dropped = CAPTURE_DROPPED.load(Ordering::Relaxed);
        if self.frames > 0 {
            let open_in = level_db(self.open_input, self.open);
            let open_out = level_db(self.open_output, self.open);
            debug!(
                frames = self.frames,
                zero_frames = self.zero,
                input_db = level_db(self.input, self.frames),
                suppressed_db = level_db(suppressed, self.frames),
                output_db = level_db(self.output, self.frames),
                sent_input_db = open_in,
                sent_db = open_out,
                chain_gain_db = if self.open > 0 {
                    open_out - open_in
                } else {
                    0.0
                },
                sent_peak = self.peak,
                gate_open = self.open,
                gate_closes = self.closes,
                capture_dropped = dropped.saturating_sub(self.dropped),
                "voice microphone tally"
            );
        }
        *self = SendTally {
            was_open: self.was_open,
            dropped,
            ..SendTally::default()
        };
    }
}

/// Microphone frames the device callback could not hand the worker (its ring was full), process-wide.
static CAPTURE_DROPPED: AtomicU64 = AtomicU64::new(0);

/// One microphone frame through the processors and the voice gate; the meter follows. True when it goes out.
pub(crate) fn process_frame(
    frame: &mut Frame,
    processor: &mut crate::process::Processor,
    voice: &mut crate::gate::Gate,
    processing: &crate::process::ProcessingPrefs,
) -> bool {
    process_frame_inner(frame, processor, voice, processing, true)
}

/// Shared capture processing and voice gate step; `update_meter` is `false` for background
/// standalone clip capture so it never clobbers the Voice & Video settings meter.
pub(crate) fn process_frame_inner(
    frame: &mut Frame,
    processor: &mut crate::process::Processor,
    voice: &mut crate::gate::Gate,
    processing: &crate::process::ProcessingPrefs,
    update_meter: bool,
) -> bool {
    // A manual threshold is calibrated against the microphone. If it listens after noise
    // suppression, changing filters can close it on a quiet syllable at the very same input level.
    let manual = (!processing.auto_threshold() && !processing.push_to_talk()).then_some(*frame);
    let speech = processor.capture_gated(frame, processing);
    let (level, open) = voice.update(manual.as_ref().unwrap_or(frame), processing, speech);
    if update_meter {
        processing.set_meter(level, open);
    }
    open
}

/// The open microphone; dropping it closes it.
#[allow(dead_code, reason = "held for its drop")]
enum InputStream {
    Cpal(cpal::Stream),
    /// Without the system's processing (`bypassSystemInputProcessing`).
    #[cfg(windows)]
    Raw(dc_winaudio::RawMicrophone),
}

struct Streams {
    host: cpal::Host,
    output_on: OpenedOn,
    input_on: OpenedOn,
    input_stream: Option<InputStream>,
    output_stream: Option<cpal::Stream>,
    input: rtrb::Consumer<Frame>,
    output: Option<rtrb::Producer<Stereo>>,
}

fn open_output_stream(
    host: &cpal::Host,
    device: &cpal::Device,
    config: &cpal::SupportedStreamConfig,
    render: Playback,
    gate: &Arc<Gate>,
) -> Result<cpal::Stream, &'static str> {
    let stream_config = pulse_buffer(host, config.config());
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => output_stream::<f32>(device, &stream_config, render, gate),
        cpal::SampleFormat::I16 => output_stream::<i16>(device, &stream_config, render, gate),
        cpal::SampleFormat::I32 => output_stream::<i32>(device, &stream_config, render, gate),
        cpal::SampleFormat::U16 => output_stream::<u16>(device, &stream_config, render, gate),
        _ => Err("Speaker sample format is not supported"),
    }?;
    stream
        .play()
        .map_err(|_| "Could not start speaker playback")?;
    Ok(stream)
}

struct OpenedOutput {
    stream: cpal::Stream,
    output: Option<rtrb::Producer<Stereo>>,
    on: OpenedOn,
}

fn open_output_for(
    host: &cpal::Host,
    gate: &Arc<Gate>,
    driver: &mut PlaybackDriver,
    chosen: bool,
) -> Result<OpenedOutput, &'static str> {
    let (device, on) = Streams::speaker(host, chosen)?;
    let config = output_config(&device)?;
    report_opened(
        "voice speaker opened",
        prefs().output_device(),
        &device,
        config.sample_rate(),
        config.channels().into(),
    );
    match driver {
        PlaybackDriver::Call {
            playout,
            render_tap,
            loopback_send,
            ..
        } => {
            let (reader, tap) = playout.open_reader();
            let render = Playback::new_call(config.sample_rate(), reader);
            let stream = open_output_stream(host, &device, &config, render, gate)?;
            *render_tap = Some(tap);
            *loopback_send = Some(playout.open_loopback());
            Ok(OpenedOutput {
                stream,
                output: None,
                on,
            })
        }
        PlaybackDriver::Preview { .. } => {
            let (output, output_read) = rtrb::RingBuffer::new(RING);
            let render = Playback::new(config.sample_rate(), output_read);
            let stream = open_output_stream(host, &device, &config, render, gate)?;
            Ok(OpenedOutput {
                stream,
                output: Some(output),
                on,
            })
        }
    }
}

impl Streams {
    /// The picked speaker, unless `chosen` leaves it out, or the default one.
    fn speaker(host: &cpal::Host, chosen: bool) -> Result<(cpal::Device, OpenedOn), &'static str> {
        let picked = chosen
            .then(|| pick(host.output_devices().ok(), prefs().output_device()))
            .flatten();
        if let Some(device) = picked {
            let on = OpenedOn {
                chosen: true,
                default_id: None,
            };
            return Ok((device, on));
        }
        let device = host
            .default_output_device()
            .ok_or("No default speaker is available")?;
        let on = OpenedOn::default_device(&device);
        Ok((device, on))
    }

    fn open(
        gate: &Arc<Gate>,
        driver: &mut PlaybackDriver,
        chosen: bool,
    ) -> Result<Self, &'static str> {
        let host = cpal::default_host();
        let speaker = open_output_for(&host, gate, driver, chosen)?;
        // A missing microphone leaves the call listen-only; the worker keeps retrying.
        let (input_stream, input, input_on) = match open_input(&host, gate) {
            Ok((stream, ring, on)) => (Some(stream), ring, on),
            Err(error) => {
                debug!("voice microphone unavailable: {error}");
                (None, rtrb::RingBuffer::new(RING).1, OpenedOn::default())
            }
        };
        Ok(Self {
            host,
            output_on: speaker.on,
            input_on,
            input_stream,
            output_stream: Some(speaker.stream),
            input,
            output: speaker.output,
        })
    }
}

fn open_input(
    host: &cpal::Host,
    gate: &Arc<Gate>,
) -> Result<(InputStream, rtrb::Consumer<Frame>, OpenedOn), &'static str> {
    let chosen = pick(host.input_devices().ok(), prefs().input_device());
    let follow_default = chosen.is_none();
    let device = chosen
        .or_else(|| host.default_input_device())
        .ok_or("No default microphone is available")?;
    #[cfg(windows)]
    if prefs().bypass_processing() {
        match open_raw_input(&device, follow_default, gate) {
            Ok((stream, ring)) => {
                // On the default it changes over by itself.
                let on = OpenedOn {
                    chosen: !follow_default,
                    default_id: None,
                };
                return Ok((stream, ring, on));
            }
            // As Discord does, a device that refuses is opened with its processing on.
            Err(error) => debug!("microphone keeps the system's processing: {error}"),
        }
    }
    let on = if follow_default {
        OpenedOn::default_device(&device)
    } else {
        OpenedOn {
            chosen: true,
            default_id: None,
        }
    };
    let config = input_config(&device)?;
    report_opened(
        "voice microphone opened",
        prefs().input_device(),
        &device,
        config.sample_rate(),
        config.channels().into(),
    );
    let (ring, read) = rtrb::RingBuffer::new(RING);
    let capture = Capture::new(config.sample_rate(), ring);
    let stream_config = pulse_buffer(host, config.config());
    let stream = match config.sample_format() {
        cpal::SampleFormat::F32 => input_stream::<f32>(&device, &stream_config, capture, gate),
        cpal::SampleFormat::I16 => input_stream::<i16>(&device, &stream_config, capture, gate),
        cpal::SampleFormat::I32 => input_stream::<i32>(&device, &stream_config, capture, gate),
        cpal::SampleFormat::U16 => input_stream::<u16>(&device, &stream_config, capture, gate),
        _ => Err("Microphone sample format is not supported"),
    }?;
    stream
        .play()
        .map_err(|_| "Could not start microphone; check system microphone permission")?;
    Ok((InputStream::Cpal(stream), read, on))
}

/// `device`, or with `follow_default` the default microphone and whichever replaces it, without the system's processing.
#[cfg(windows)]
fn open_raw_input(
    device: &cpal::Device,
    follow_default: bool,
    gate: &Arc<Gate>,
) -> Result<(InputStream, rtrb::Consumer<Frame>), String> {
    let endpoint = if follow_default {
        None
    } else {
        Some(device.id().map_err(|error| error.to_string())?.id().to_owned())
    };
    let (ring, read) = rtrb::RingBuffer::new(RING);
    let mut capture = Capture::new(dc_winaudio::RAW_MICROPHONE_RATE, ring);
    let (callback_gate, failure) = (gate.clone(), gate.clone());
    let stream = dc_winaudio::RawMicrophone::open(
        endpoint,
        move |data, channels| {
            thread_local! {
                static INPUT_PRIO: dc_media::throttle::AudioPriority =
                    dc_media::throttle::AudioPriority::acquire();
            }
            INPUT_PRIO.with(|_| {});
            callback_gate.input_beats.fetch_add(1, Ordering::Relaxed);
            capture.process(data, channels, &callback_gate);
        },
        move || failure.input_failed.store(true, Ordering::Release),
    )?;
    report_opened(
        "voice microphone opened without the system's processing",
        prefs().input_device(),
        device,
        dc_winaudio::RAW_MICROPHONE_RATE,
        stream.channels(),
    );
    Ok((InputStream::Raw(stream), read))
}

fn supported_format(format: cpal::SampleFormat) -> bool {
    matches!(
        format,
        cpal::SampleFormat::F32
            | cpal::SampleFormat::I16
            | cpal::SampleFormat::I32
            | cpal::SampleFormat::U16
    )
}
fn usable(config: &cpal::SupportedStreamConfig) -> bool {
    (1..=8).contains(&config.channels())
        && (8_000..=192_000).contains(&config.sample_rate())
        && supported_format(config.sample_format())
}

/// macOS keeps the device's current nominal format so CoreAudio never mutates hardware clock
/// rates or fights Bluetooth HFP switches. Elsewhere 48 kHz with the fewest channels when offered,
/// else the device default.
fn input_config(device: &cpal::Device) -> Result<cpal::SupportedStreamConfig, &'static str> {
    if cfg!(target_os = "macos")
        && let Ok(config) = device.default_input_config()
        && usable(&config)
    {
        return Ok(config);
    }
    if let Ok(supported) = device.supported_input_configs()
        && let Some(config) = supported
            .take(64)
            .filter(|c| (1..=8).contains(&c.channels()) && supported_format(c.sample_format()))
            .filter_map(|c| c.try_with_sample_rate(48_000))
            .min_by_key(|c| c.channels())
    {
        return Ok(config);
    }
    let config = device
        .default_input_config()
        .map_err(|_| "Default microphone format is unavailable")?;
    usable(&config)
        .then_some(config)
        .ok_or("Microphone format is unsupported")
}

/// Windows keeps the shared-mode default (Serein: some drivers advertise converted WASAPI
/// formats they then reject). macOS also keeps the device's current nominal format so CoreAudio
/// never mutates system DAC clock rates or fights Bluetooth HFP rate switches. Elsewhere prefer 48 kHz
/// stereo, then the fewest channels, then the default.
pub(crate) fn output_config(
    device: &cpal::Device,
) -> Result<cpal::SupportedStreamConfig, &'static str> {
    if !cfg!(any(target_os = "windows", target_os = "macos"))
        && let Ok(supported) = device.supported_output_configs()
        && let Some(config) = supported
            .take(64)
            .filter(|c| (1..=8).contains(&c.channels()) && supported_format(c.sample_format()))
            .filter_map(|c| c.try_with_sample_rate(48_000))
            .min_by_key(|c| (c.channels() != 2, c.channels()))
    {
        return Ok(config);
    }
    if let Ok(config) = device.default_output_config()
        && usable(&config)
    {
        return Ok(config);
    }
    if cfg!(target_os = "macos")
        && let Ok(supported) = device.supported_output_configs()
        && let Some(config) = supported
            .take(64)
            .filter(|c| (1..=8).contains(&c.channels()) && supported_format(c.sample_format()))
            .filter_map(|c| c.try_with_sample_rate(48_000))
            .min_by_key(|c| c.channels())
    {
        return Ok(config);
    }
    let config = device
        .default_output_config()
        .map_err(|_| "Default speaker format is unavailable")?;
    usable(&config)
        .then_some(config)
        .ok_or("Speaker format is unsupported")
}

pub(crate) fn is_fatal(error: &cpal::Error) -> bool {
    !matches!(
        error.kind(),
        cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged
    )
}

fn input_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut capture: Capture,
    gate: &Arc<Gate>,
) -> Result<cpal::Stream, &'static str>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let channels = usize::from(config.channels);
    let (callback_gate, failure) = (gate.clone(), gate.clone());
    device
        .build_input_stream(
            *config,
            move |data: &[T], _| {
                thread_local! {
                    static INPUT_PRIO: dc_media::throttle::AudioPriority =
                        dc_media::throttle::AudioPriority::acquire();
                }
                INPUT_PRIO.with(|_| {});
                callback_gate.input_beats.fetch_add(1, Ordering::Relaxed);
                capture.process(data, channels, &callback_gate);
            },
            move |error| {
                if is_fatal(&error) {
                    failure.input_failed.store(true, Ordering::Release);
                }
            },
            None,
        )
        .map_err(|_| "Could not open microphone; check device and microphone permission")
}

fn output_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut render: Playback,
    gate: &Arc<Gate>,
) -> Result<cpal::Stream, &'static str>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let channels = usize::from(config.channels);
    let (callback_gate, failure) = (gate.clone(), gate.clone());
    device
        .build_output_stream(
            *config,
            move |data: &mut [T], _| {
                thread_local! {
                    static OUTPUT_PRIO: dc_media::throttle::AudioPriority =
                        dc_media::throttle::AudioPriority::acquire();
                }
                OUTPUT_PRIO.with(|_| {});
                callback_gate.output_beats.fetch_add(1, Ordering::Relaxed);
                render.render(data, channels, &callback_gate);
            },
            move |error| {
                if is_fatal(&error) {
                    failure.output_failed.store(true, Ordering::Release);
                }
            },
            None,
        )
        .map_err(|_| "Could not open speaker device")
}

fn sanitize(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Downmix to mono and resample linearly to 48 kHz 960-sample frames.
// Serein: linear conversion is a fallback for devices lacking 48 kHz.
struct Capture {
    rate: u32,
    generation: u64,
    previous: Option<f32>,
    phase: f64,
    step: f64,
    frame: Frame,
    index: usize,
    output: rtrb::Producer<Frame>,
}
impl Capture {
    fn new(rate: u32, output: rtrb::Producer<Frame>) -> Self {
        Self {
            rate,
            generation: 0,
            previous: None,
            phase: 0.0,
            step: f64::from(rate) / 48_000.0,
            frame: [0.0; 960],
            index: 0,
            output,
        }
    }
    fn process<T: cpal::SizedSample>(&mut self, data: &[T], channels: usize, gate: &Gate)
    where
        f32: cpal::FromSample<T>,
    {
        let generation = gate.capture_generation.load(Ordering::Acquire);
        if generation != self.generation {
            self.generation = generation;
            self.reset();
        }
        if channels == 0 {
            self.reset();
            return;
        }
        let mono = data.chunks_exact(channels).map(|frame| {
            let sample = frame.iter().map(|v| v.to_sample::<f32>()).sum::<f32>() / channels as f32;
            sanitize(sample) * prefs().input_gain()
        });
        if let Some(command) = gate.command
            && !gate.stopped.load(Ordering::Acquire)
        {
            command.copy(self.rate, mono.clone());
        }
        if !gate.capturing() {
            self.reset();
            return;
        }
        for sample in mono {
            self.sample(sample);
        }
    }
    fn reset(&mut self) {
        self.previous = None;
        self.phase = 0.0;
        self.index = 0;
        self.frame.fill(0.0);
    }
    fn sample(&mut self, sample: f32) {
        if let Some(previous) = self.previous {
            while self.phase < 1.0 {
                self.frame[self.index] = previous + (sample - previous) * self.phase as f32;
                self.index += 1;
                if self.index == 960 {
                    // A full ring drops this frame; the worker drains it every 5 ms.
                    if self.output.push(self.frame).is_err() {
                        CAPTURE_DROPPED.fetch_add(1, Ordering::Relaxed);
                    }
                    self.index = 0;
                }
                self.phase += self.step;
            }
            self.phase -= 1.0;
        }
        self.previous = Some(sample);
    }
}

/// Resample 48 kHz stereo frames linearly to the device rate. A mono device gets the mean of both channels; on more
/// than two the front pair carries left and right and every other channel their mean.
///
/// For live calls (`Call`), each 10 ms block is pulled directly inside the OS audio callback from [`PlayoutReader`] with
/// zero priming delay or frame-drop lean; NetEq stretches cleanly inside the mixer on the device cadence. For the local
/// microphone preview (`Loopback`), `PLAYBACK_PRIME` and `PLAYBACK_MAX_LEAN` cushion channel handoff drift.
enum PlaybackSource {
    Call(PlayoutReader),
    Loopback {
        input: rtrb::Consumer<Stereo>,
        level: f64,
        primed: bool,
    },
}

struct Playback {
    generation: u64,
    source: PlaybackSource,
    frame: Stereo,
    /// The next sample pair of `frame`; 480 (10 ms) for `Call` or 960 (20 ms) for `Loopback` when exhausted.
    index: usize,
    previous: [f32; 2],
    next: [f32; 2],
    phase: f64,
    step: f64,
    /// `step` at the nominal rates.
    base_step: f64,
}

/// Frames that wait before playback starts in loopback preview mode, and the level drift correction holds.
const PLAYBACK_PRIME: usize = 2;
/// The largest lean of the preview playback rate: 0.2 %.
const PLAYBACK_MAX_LEAN: f64 = 0.002;

impl Playback {
    fn new_call(rate: u32, reader: PlayoutReader) -> Self {
        let base_step = 48_000.0 / f64::from(rate);
        Self {
            generation: 0,
            source: PlaybackSource::Call(reader),
            frame: [0.0; 1920],
            index: 480,
            previous: [0.0; 2],
            next: [0.0; 2],
            phase: 1.0,
            step: base_step,
            base_step,
        }
    }

    fn new(rate: u32, input: rtrb::Consumer<Stereo>) -> Self {
        let base_step = 48_000.0 / f64::from(rate);
        Self {
            generation: 0,
            source: PlaybackSource::Loopback {
                input,
                level: PLAYBACK_PRIME as f64,
                primed: false,
            },
            frame: [0.0; 1920],
            index: 960,
            previous: [0.0; 2],
            next: [0.0; 2],
            phase: 1.0,
            step: base_step,
            base_step,
        }
    }

    fn render<T: cpal::SizedSample + cpal::FromSample<f32>>(
        &mut self,
        data: &mut [T],
        channels: usize,
        gate: &Gate,
    ) {
        let generation = gate.playback_generation.load(Ordering::Acquire);
        if generation != self.generation {
            self.generation = generation;
            self.reset();
        }
        let playing = gate.playback();
        let loopback = gate.loopback();
        if matches!(self.source, PlaybackSource::Loopback { .. }) && (!playing || channels == 0) {
            self.reset();
            data.fill(T::from_sample(0.0));
            return;
        }
        if channels == 0 {
            self.reset();
            return;
        }
        let gain = if playing || loopback {
            prefs().output_gain()
        } else {
            0.0
        };
        for frame in data.chunks_mut(channels) {
            let [left, right] = self
                .sample_for(playing, loopback)
                .map(|value| (value * gain).clamp(-1.0, 1.0));
            if let [only] = frame {
                *only = T::from_sample((left + right) * 0.5);
                continue;
            }
            for (channel, out) in frame.iter_mut().enumerate() {
                *out = T::from_sample(match channel {
                    0 => left,
                    1 => right,
                    _ => (left + right) * 0.5,
                });
            }
        }
    }

    fn reset(&mut self) {
        self.frame.fill(0.0);
        self.previous = [0.0; 2];
        self.next = [0.0; 2];
        self.phase = 1.0;
        self.step = self.base_step;
        match &mut self.source {
            PlaybackSource::Call(reader) => {
                reader.clear();
                self.index = 480;
            }
            PlaybackSource::Loopback {
                input,
                level,
                primed,
            } => {
                for _ in 0..RING {
                    if input.pop().is_err() {
                        break;
                    }
                }
                self.index = 960;
                *primed = false;
                *level = PLAYBACK_PRIME as f64;
            }
        }
    }

    fn pull(&mut self, playing: bool, loopback: bool) -> [f32; 2] {
        match &mut self.source {
            PlaybackSource::Call(reader) => {
                if self.index >= 480 {
                    let block: &mut [f32; 960] =
                        (&mut self.frame[..960]).try_into().expect("10 ms block");
                    let _ = reader.pull_10ms_with_loopback(block, playing, loopback);
                    self.index = 0;
                }
            }
            PlaybackSource::Loopback {
                input,
                level,
                primed,
            } => {
                if self.index >= 960 {
                    let waiting = input.slots();
                    if !*primed && waiting >= PLAYBACK_PRIME {
                        *primed = true;
                    }
                    self.frame = match (*primed).then(|| input.pop().ok()).flatten() {
                        Some(frame) => {
                            *level = *level * 0.99 + waiting as f64 * 0.01;
                            let lean = ((*level - PLAYBACK_PRIME as f64) * 0.001)
                                .clamp(-PLAYBACK_MAX_LEAN, PLAYBACK_MAX_LEAN);
                            self.step = self.base_step * (1.0 + lean);
                            frame
                        }
                        None => {
                            // Dry: one frame of silence, then wait for the prime again.
                            *primed = false;
                            [0.0; 1920]
                        }
                    };
                    self.index = 0;
                }
            }
        }
        let pair = [self.frame[self.index * 2], self.frame[self.index * 2 + 1]];
        self.index += 1;
        pair.map(sanitize)
    }

    fn sample_for(&mut self, playing: bool, loopback: bool) -> [f32; 2] {
        while self.phase >= 1.0 {
            self.previous = self.next;
            self.next = self.pull(playing, loopback);
            self.phase -= 1.0;
        }
        let t = self.phase as f32;
        let value = [0, 1].map(|c| self.previous[c] + (self.next[c] - self.previous[c]) * t);
        self.phase += self.step;
        value
    }

    #[cfg(test)]
    fn loopback_empty(&mut self) -> bool {
        match &mut self.source {
            PlaybackSource::Loopback { input, .. } => input.pop().is_err(),
            PlaybackSource::Call(_) => true,
        }
    }
}

/// The microphone outside a call: the settings page's meters, and Mic Test's playback of what would be sent. The same
/// processors and gate as a call run on the same worker; nothing goes to the network. Dropping it closes the devices.
pub struct Preview {
    _audio: Audio,
    loopback: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

/// Opens the microphone (and the speaker, for `loopback`).
pub fn preview(loopback: bool) -> Result<Preview, &'static str> {
    let (capture_send, capture) = mpsc::sync_channel::<Captured>(8);
    let (playback, playback_receive) = mpsc::sync_channel::<Stereo>(8);
    let audio = Audio::start_preview(capture_send, playback_receive)?;
    audio.set_ready(true);
    audio.set_controls(false, false);
    let loopback = Arc::new(AtomicBool::new(loopback));
    let stop = Arc::new(AtomicBool::new(false));
    let (forward_loopback, forward_stop) = (loopback.clone(), stop.clone());
    std::thread::Builder::new()
        .name("dc-voice-preview".into())
        .spawn(move || {
            while !forward_stop.load(Ordering::Acquire) {
                match capture.recv_timeout(Duration::from_millis(100)) {
                    Ok(captured) => {
                        if let Some(frame) =
                            mic_test_playback(&captured, forward_loopback.load(Ordering::Acquire))
                        {
                            let _ = playback.try_send(frame);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .map_err(|_| "Could not start the microphone preview")?;
    Ok(Preview {
        _audio: audio,
        loopback,
        stop,
    })
}

/// What Mic Test plays of one microphone frame: every processed frame while it runs, the gate's verdict aside. Outside
/// a call there is no connection and so no input mode, and the official loopback is not gated by one (`setLoopback`
/// of module 31595 takes the processing options only; `setInputMode` belongs to the connection).
fn mic_test_playback(captured: &Captured, testing: bool) -> Option<Stereo> {
    testing.then(|| crate::to_stereo(&captured.frame))
}

impl Preview {
    /// Mic Test: hear the processed microphone (`setLoopback("mic_test", …)`).
    pub fn set_loopback(&self, on: bool) {
        self.loopback.store(on, Ordering::Release);
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// The microphone of a voice message recording (a child module so it can use what this one keeps private).
#[path = "voice_input.rs"]
pub(crate) mod voice_input;

/// Standalone microphone capture for Clips without streaming outside a voice call.
#[path = "clip_mic.rs"]
pub mod clip_mic;

/// Stereo 48 kHz capture resampler for Go Live capture-device audio input (`audioDeviceGuid`, module 754712).
/// Preserves left/right channels (duplicating mono to both) and emits 20 ms 48 kHz stereo frames.
struct StereoCapture {
    previous: Option<[f32; 2]>,
    phase: f64,
    step: f64,
    frame: Stereo,
    index: usize,
    output: rtrb::Producer<Stereo>,
}

impl StereoCapture {
    fn new(rate: u32, output: rtrb::Producer<Stereo>) -> Self {
        Self {
            previous: None,
            phase: 0.0,
            step: f64::from(rate.max(1)) / 48_000.0,
            frame: [0.0; 1920],
            index: 0,
            output,
        }
    }

    fn process<T: cpal::SizedSample>(&mut self, data: &[T], channels: usize, stop: &AtomicBool)
    where
        f32: cpal::FromSample<T>,
    {
        if stop.load(Ordering::Acquire) || channels == 0 {
            return;
        }
        for frame in data.chunks_exact(channels) {
            let left = sanitize(frame[0].to_sample::<f32>());
            let right = if channels >= 2 {
                sanitize(frame[1].to_sample::<f32>())
            } else {
                left
            };
            self.sample([left, right]);
        }
    }

    fn sample(&mut self, sample: [f32; 2]) {
        if let Some(previous) = self.previous {
            while self.phase < 1.0 {
                let t = self.phase as f32;
                self.frame[self.index] = previous[0] + (sample[0] - previous[0]) * t;
                self.frame[self.index + 1] = previous[1] + (sample[1] - previous[1]) * t;
                self.index += 2;
                if self.index == 1920 {
                    let _ = self.output.push(self.frame);
                    self.index = 0;
                }
                self.phase += self.step;
            }
            self.phase -= 1.0;
        }
        self.previous = Some(sample);
    }
}

fn device_audio_input_config(
    device: &cpal::Device,
) -> Result<cpal::SupportedStreamConfig, &'static str> {
    if cfg!(any(target_os = "windows", target_os = "macos"))
        && let Ok(config) = device.default_input_config()
        && usable(&config)
    {
        return Ok(config);
    }
    if let Ok(supported) = device.supported_input_configs() {
        let candidates: Vec<_> = supported
            .take(64)
            .filter(|c| (1..=8).contains(&c.channels()) && supported_format(c.sample_format()))
            .filter_map(|c| c.try_with_sample_rate(48_000))
            .collect();
        // Prefer stereo (2 channels) for capture cards, otherwise the lowest channel count.
        if let Some(config) = candidates
            .into_iter()
            .min_by_key(|c| (c.channels() != 2, c.channels()))
        {
            return Ok(config);
        }
    }
    let config = device
        .default_input_config()
        .map_err(|_| "Default audio input format is unavailable")?;
    usable(&config)
        .then_some(config)
        .ok_or("Audio input format is unsupported")
}

fn build_stereo_input_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut capture: StereoCapture,
    stop: &Arc<AtomicBool>,
    failed: &Arc<AtomicBool>,
) -> Result<cpal::Stream, &'static str>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let channels = usize::from(config.channels);
    let cb_stop = stop.clone();
    let cb_failed = failed.clone();
    device
        .build_input_stream(
            *config,
            move |data: &[T], _| {
                capture.process(data, channels, &cb_stop);
            },
            move |error| {
                if is_fatal(&error) {
                    cb_failed.store(true, Ordering::Release);
                }
            },
            None,
        )
        .map_err(|_| "Could not open capture device audio input")
}

/// Captures stereo 48 kHz audio from a named input endpoint (such as a capture card's audio interface)
/// and delivers 20 ms [`dc_media::screen::AudioChunk`]s for a Go Live device stream.
pub(crate) struct DeviceAudioCapture {
    stop: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DeviceAudioCapture {
    pub(crate) fn start(
        device_name: Option<String>,
        mut on_chunk: impl FnMut(dc_media::screen::AudioChunk) + Send + 'static,
    ) -> Result<Self, &'static str> {
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker_failed = failed.clone();
        let worker_finished = finished.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), &'static str>>(1);
        let thread = std::thread::Builder::new()
            .name("dc-voice-device-audio".into())
            .spawn(move || {
                struct MarkFinished(Arc<AtomicBool>);
                impl Drop for MarkFinished {
                    fn drop(&mut self) {
                        self.0.store(true, Ordering::Release);
                    }
                }
                let _done = MarkFinished(worker_finished);
                let host = cpal::default_host();
                let wanted = device_name.filter(|name| !name.is_empty());
                let device = match wanted {
                    Some(name) => pick(host.input_devices().ok(), Some(name))
                        .ok_or("Selected audio input device is unavailable"),
                    None => host
                        .default_input_device()
                        .ok_or("No default audio input device is available"),
                };
                let device = match device {
                    Ok(device) => device,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let config = match device_audio_input_config(&device) {
                    Ok(config) => config,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                let (ring, mut read) = rtrb::RingBuffer::new(RING);
                let capture = StereoCapture::new(config.sample_rate(), ring);
                let stream_config = pulse_buffer(&host, config.config());
                let stream = match config.sample_format() {
                    cpal::SampleFormat::F32 => build_stereo_input_stream::<f32>(
                        &device,
                        &stream_config,
                        capture,
                        &worker_stop,
                        &worker_failed,
                    ),
                    cpal::SampleFormat::I16 => build_stereo_input_stream::<i16>(
                        &device,
                        &stream_config,
                        capture,
                        &worker_stop,
                        &worker_failed,
                    ),
                    cpal::SampleFormat::I32 => build_stereo_input_stream::<i32>(
                        &device,
                        &stream_config,
                        capture,
                        &worker_stop,
                        &worker_failed,
                    ),
                    cpal::SampleFormat::U16 => build_stereo_input_stream::<u16>(
                        &device,
                        &stream_config,
                        capture,
                        &worker_stop,
                        &worker_failed,
                    ),
                    _ => Err("Audio input sample format is not supported"),
                };
                let stream = match stream {
                    Ok(stream) => stream,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                if stream.play().is_err() {
                    let _ = ready_tx.send(Err("Could not start capture device audio input"));
                    return;
                }
                debug!(
                    rate = config.sample_rate(),
                    channels = config.channels(),
                    "go live capture device audio opened"
                );
                let _ = ready_tx.send(Ok(()));
                while !worker_stop.load(Ordering::Acquire) && !worker_failed.load(Ordering::Acquire)
                {
                    let mut drained = false;
                    while let Ok(frame) = read.pop() {
                        drained = true;
                        if worker_stop.load(Ordering::Acquire) {
                            break;
                        }
                        on_chunk(dc_media::screen::AudioChunk {
                            samples: frame.to_vec(),
                        });
                    }
                    if !drained {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                drop(stream);
            })
            .map_err(|_| "Could not start capture device audio thread")?;
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self {
                stop,
                failed,
                finished,
                thread: Some(thread),
            }),
            Ok(Err(error)) => {
                stop.store(true, Ordering::Release);
                let _ = thread.join();
                Err(error)
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                Err("Capture device audio input timed out")
            }
        }
    }

    /// Whether the audio worker reported a fatal error or exited without a stop request.
    pub(crate) fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
            || (self.finished.load(Ordering::Acquire) && !self.stop.load(Ordering::Acquire))
    }

    #[cfg(test)]
    pub(crate) fn from_test_flags(
        stop: Arc<AtomicBool>,
        failed: Arc<AtomicBool>,
        finished: Arc<AtomicBool>,
    ) -> Self {
        Self {
            stop,
            failed,
            finished,
            thread: None,
        }
    }
}

impl Drop for DeviceAudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !thread.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            if thread.is_finished() {
                let _ = thread.join();
            }
        }
    }
}

/// A call's speaker callback without a device: what the OS buffer receives, for offline level measurements.
#[cfg(test)]
pub(crate) struct TestSpeaker {
    playback: Playback,
    gate: Gate,
    channels: usize,
}

#[cfg(test)]
impl TestSpeaker {
    pub(crate) fn new(rate: u32, channels: usize, reader: PlayoutReader) -> Self {
        let gate = Gate::default();
        gate.ready.store(true, Ordering::Release);
        Self {
            playback: Playback::new_call(rate, reader),
            gate,
            channels,
        }
    }

    /// Fills one interleaved device buffer.
    pub(crate) fn render(&mut self, out: &mut [f32]) {
        self.playback.render(out, self.channels, &self.gate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_gate() -> Gate {
        let gate = Gate::default();
        gate.ready.store(true, Ordering::Release);
        gate
    }

    /// Turning the bypass on or off opens the microphone again; saving the same value (every commit of the page) does
    /// not, or each slider step would cut the call's sound.
    #[test]
    fn the_bypass_reopens_the_microphone_only_when_it_changes() {
        let prefs = Prefs::new();
        let opened = || prefs.input_generation.load(Ordering::Acquire);
        assert!(prefs.bypass_processing(), "on by default, as Discord's");
        prefs.set_bypass_processing(true);
        assert_eq!(opened(), 0);
        prefs.set_bypass_processing(false);
        assert!(!prefs.bypass_processing());
        assert_eq!(opened(), u64::from(cfg!(windows)));
    }

    #[test]
    fn a_call_goes_where_its_speaker_belongs() {
        let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        let both = names(&["Speakers", "Headset"]);
        let speakers = names(&["Speakers"]);
        let on_default = |id: &str| OpenedOn {
            chosen: false,
            default_id: Some(id.to_owned()),
        };
        let on_chosen = OpenedOn {
            chosen: true,
            default_id: None,
        };
        // Nothing picked: with the system's default.
        assert_eq!(on_default("1").belongs(None, &both, Some("1")), Move::Stay);
        assert_eq!(on_default("1").belongs(None, &both, Some("2")), Move::Reopen);
        // No default for a moment, or a stream that follows it by itself.
        assert_eq!(on_default("1").belongs(None, &both, None), Move::Stay);
        assert_eq!(OpenedOn::default().belongs(None, &both, Some("2")), Move::Stay);
        // A picked headset that comes, stays and goes; the default does not matter while it is there.
        let headset = Some("Headset");
        assert_eq!(on_default("1").belongs(headset, &speakers, Some("1")), Move::Stay);
        assert_eq!(on_default("1").belongs(headset, &both, Some("1")), Move::TryChosen);
        assert_eq!(on_chosen.belongs(headset, &both, Some("2")), Move::Stay);
        assert_eq!(on_chosen.belongs(headset, &speakers, Some("1")), Move::Reopen);
        assert_eq!(on_chosen.belongs(headset, &[], None), Move::Stay);
    }

    #[test]
    fn a_picked_speaker_that_does_not_open_is_tried_less_and_less() {
        let start = Instant::now();
        let mut follow = Follow {
            seen: 7,
            try_at: None,
            wait: CHOSEN_RETRY_DELAY,
        };
        assert!(!follow.due(7, start));
        assert!(follow.due(8, start), "the devices changed");
        assert!(!follow.due(8, start), "seen");
        follow.put_off(start);
        assert!(!follow.due(8, start + Duration::from_secs(4)));
        assert!(follow.due(8, start + Duration::from_secs(5)));
        follow.put_off(start);
        assert!(!follow.due(8, start + Duration::from_secs(9)));
        assert!(follow.due(8, start + Duration::from_secs(10)));
        // Another change starts over.
        assert!(follow.due(9, start));
        follow.put_off(start);
        assert!(follow.due(9, start + Duration::from_secs(5)));
    }

    #[test]
    fn a_stream_without_callbacks_is_dead_after_a_while() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut beat = Beat::new(start);
        // It runs, then stops at 1000 ms.
        let stalled: Vec<u64> = (0..12_000u64)
            .step_by(100)
            .filter(|ms| beat.stalled((*ms).min(1_000) / 100, at(*ms)))
            .collect();
        assert_eq!(stalled, [4_000, 10_000], "three seconds, then six");
        // It runs again: the wait is short again.
        assert!(!beat.stalled(500, at(12_000)));
        // The PC slept for an hour: the thread stood still too.
        assert!(!beat.stalled(500, at(3_612_000)));
    }

    #[test]
    fn the_log_tells_a_missing_device_from_the_default() {
        assert_eq!(picked_as(None, "Mic"), "default");
        assert_eq!(picked_as(Some("Mic"), "Mic"), "chosen");
        assert_eq!(
            picked_as(Some("Headset"), "Mic"),
            "default, the chosen one is missing"
        );
    }

    #[test]
    fn capture_resamples_downmixes_and_respects_the_gate() {
        // 44.1 kHz stereo in: 882 input frames make one 960-sample 48 kHz frame.
        let (ring, mut read) = rtrb::RingBuffer::new(RING);
        let mut capture = Capture::new(44_100, ring);
        let gate = open_gate();
        let stereo: Vec<f32> = std::iter::repeat_n([0.5f32, -0.1], 900).flatten().collect();
        capture.process(&stereo, 2, &gate);
        let frame = read.pop().expect("one frame");
        assert!(
            frame.iter().all(|s| (s - 0.2).abs() < 1e-6),
            "mean of both channels"
        );
        assert!(read.pop().is_err());

        gate.muted.store(true, Ordering::Release);
        capture.process(&stereo, 2, &gate);
        assert!(read.pop().is_err(), "muted microphone produces nothing");
    }

    #[test]
    fn a_muted_microphone_reaches_the_voice_command_and_never_the_call() {
        let tap: &'static crate::clip_command::Tap =
            Box::leak(Box::new(crate::clip_command::Tap::new()));
        let (ring, mut call) = rtrb::RingBuffer::new(RING);
        let mut capture = Capture::new(48_000, ring);
        let gate = Gate {
            command: Some(tap),
            ..open_gate()
        };
        let (secret, open) = ([0.7f32; 2_400], [0.2f32; 2_400]);
        gate.muted.store(true, Ordering::Release);
        capture.process(&secret, 1, &gate);
        let mut command = tap.connect(&Arc::default());
        capture.process(&secret, 1, &gate);
        assert_eq!(command.slots(), secret.len(), "heard on this computer");
        assert!(call.pop().is_err(), "not sent");
        while command.pop().is_ok() {}

        // Unmuted, the call gets what is said from now on, and nothing from before.
        gate.muted.store(false, Ordering::Release);
        gate.capture_generation.fetch_add(1, Ordering::AcqRel);
        capture.process(&open, 1, &gate);
        let gain = prefs().input_gain();
        for _ in 0..2 {
            let frame = call.pop().expect("one frame");
            assert!(frame.iter().all(|s| (s - 0.2 * gain).abs() < 1e-6));
        }
        assert_eq!(command.slots(), open.len());

        // A closed microphone gives nothing to either.
        gate.stopped.store(true, Ordering::Release);
        capture.process(&secret, 1, &gate);
        assert_eq!(command.slots(), open.len());
        assert!(call.pop().is_err());
    }

    #[test]
    fn only_the_call_and_the_clip_microphone_can_reach_the_voice_command() {
        assert!(Gate::default().command.is_none());
    }

    #[test]
    fn playback_upsamples_fills_channels_and_silences_when_deafened() {
        let (mut ring, read) = rtrb::RingBuffer::new(RING);
        let mut playback = Playback::new(96_000, read);
        let gate = open_gate();
        // Left 0.25, right -0.5.
        let frame: Stereo = std::array::from_fn(|i| if i % 2 == 0 { 0.25 } else { -0.5 });
        ring.push(frame).unwrap();
        ring.push(frame).unwrap();
        let mut data = vec![0.0f32; 2 * 1920];
        playback.render(&mut data, 2, &gate);
        // The first sample ramps from silence; the rest hold the frame's values, each on its own channel.
        for pair in data[4..].as_chunks::<2>().0 {
            assert!((pair[0] - 0.25).abs() < 1e-6 && (pair[1] + 0.5).abs() < 1e-6);
        }
        // A mono device hears the mean, a 5.1 one left and right in front and the mean elsewhere.
        let mut mono = vec![0.0f32; 100];
        playback.render(&mut mono, 1, &gate);
        assert!(mono.iter().all(|s| (s + 0.125).abs() < 1e-6));
        let mut surround = vec![0.0f32; 60];
        playback.render(&mut surround, 6, &gate);
        assert_eq!(
            &surround[..6],
            &[0.25, -0.5, -0.125, -0.125, -0.125, -0.125]
        );

        gate.deafened.store(true, Ordering::Release);
        ring.push([0.25; 1920]).unwrap();
        playback.render(&mut data, 2, &gate);
        assert!(data.iter().all(|s| *s == 0.0));
        assert!(playback.loopback_empty(), "queued audio was flushed");
    }

    #[test]
    fn playback_waits_for_two_frames_and_leans_against_clock_drift() {
        for drift_ppm in [1000i64, -1000] {
            let (mut ring, read) = rtrb::RingBuffer::new(RING);
            let mut playback = Playback::new(48_000, read);
            let gate = open_gate();
            let mut data = vec![0.0f32; 2 * 480];
            // One frame: not yet.
            ring.push([0.5; 1920]).unwrap();
            playback.render(&mut data, 2, &gate);
            assert!(data.iter().all(|s| *s == 0.0), "primes first");
            ring.push([0.5; 1920]).unwrap();
            // Ten minutes: the producer's clock runs `drift_ppm` against the device's 10 ms callbacks.
            let (mut produced, mut owed, mut silent_after_start) = (0i64, 0i64, 0);
            for callback in 0..60_000i64 {
                playback.render(&mut data, 2, &gate);
                if callback > 4 && data.contains(&0.0) {
                    silent_after_start += 1;
                }
                owed += 1_000_000 + drift_ppm;
                while owed >= 2_000_000 {
                    owed -= 2_000_000;
                    produced += 1;
                    assert!(
                        ring.push([0.5; 1920]).is_ok(),
                        "{drift_ppm}: ring full after {produced} frames"
                    );
                }
            }
            assert_eq!(silent_after_start, 0, "{drift_ppm}: ran dry");
            assert!(
                ring.slots() >= RING - 4,
                "{drift_ppm}: {} waiting",
                RING - ring.slots()
            );
        }
    }

    #[test]
    fn mic_test_plays_the_processed_microphone_whether_or_not_the_gate_is_open() {
        let voice = Captured {
            frame: [0.25; 960],
            open: true,
        };
        let below_threshold = Captured {
            frame: [0.05; 960],
            open: false,
        };
        // Push to talk not held, or under the sensitivity: still heard while testing.
        assert_eq!(
            mic_test_playback(&below_threshold, true),
            Some([0.05; 1920])
        );
        assert_eq!(mic_test_playback(&voice, true), Some([0.25; 1920]));
        // Not testing: nothing plays.
        assert_eq!(mic_test_playback(&voice, false), None);
    }

    #[test]
    fn non_finite_samples_become_silence() {
        assert_eq!(sanitize(f32::NAN), 0.0);
        assert_eq!(sanitize(3.0), 1.0);
        assert_eq!(sanitize(-0.5), -0.5);
    }

    #[test]
    fn call_playout_has_zero_prime_and_handles_arbitrary_buffer_sizes() {
        use opus2::{Application, Channels, Encoder};

        let sidechain = Arc::new(AtomicU32::new(0));
        let playout = CallPlayout::new(sidechain);
        let (reader, mut tap) = playout.open_reader();
        let mut playback = Playback::new_call(48_000, reader);
        let gate = open_gate();

        playout.announce(1, 501).unwrap();
        let mut encoder = Encoder::new(48_000, Channels::Mono, Application::Voip).unwrap();
        let mut scratch = [0u8; 1275];
        for pre in -2..0isize {
            let pcm: Frame =
                std::array::from_fn(|i| ((pre * 960 + i as isize) as f32 * 0.04).sin() * 0.3);
            let _ = encoder.encode_float(&pcm, &mut scratch).unwrap();
        }
        for seq in 0..8usize {
            let pcm: Frame = std::array::from_fn(|i| ((seq * 960 + i) as f32 * 0.04).sin() * 0.3);
            let len = encoder.encode_float(&pcm, &mut scratch).unwrap();
            playout.push_packet(501, seq as u16, (seq * 960) as u32, &scratch[..len]);
        }

        // First tiny WASAPI-style buffer (128 stereo frames) renders immediately with zero prime delay!
        let mut first_buf = vec![0.0f32; 128 * 2];
        playback.render(&mut first_buf, 2, &gate);
        assert!(first_buf.iter().any(|s| s.abs() > 0.01));

        // Arbitrary irregular buffer sizes pull seamlessly across 10 ms staging boundaries.
        for frames in [440usize, 137, 512, 1024] {
            let mut out = vec![0.0f32; frames * 2];
            playback.render(&mut out, 2, &gate);
            assert!(out.iter().any(|s| s.abs() > 0.01));
        }

        // Mono reference frames arrive in order on render_tap for AEC3/Recorder.
        let mut tap_count = 0;
        while tap.pop().is_ok() {
            tap_count += 1;
        }
        assert!(tap_count >= 2);

        // Deafening zeroes the callback buffer and flushes the mixer.
        gate.deafened.store(true, Ordering::Release);
        let mut deaf_buf = vec![0.0f32; 480 * 2];
        playback.render(&mut deaf_buf, 2, &gate);
        assert!(deaf_buf.iter().all(|&s| s == 0.0));
    }

    #[test]
    fn stereo_device_audio_preserves_channels_and_resamples_to_48khz() {
        let stop = AtomicBool::new(false);
        let (ring, mut read) = rtrb::RingBuffer::new(RING);
        let mut capture = StereoCapture::new(44_100, ring);
        let stereo: Vec<f32> = std::iter::repeat_n([0.6f32, -0.3], 900).flatten().collect();
        capture.process(&stereo, 2, &stop);
        let frame = read.pop().expect("one 48 kHz stereo frame");
        for pair in frame.as_chunks::<2>().0 {
            assert!((pair[0] - 0.6).abs() < 1e-5);
            assert!((pair[1] + 0.3).abs() < 1e-5);
        }

        // Mono input duplicates onto both left and right channels.
        let (ring, mut read) = rtrb::RingBuffer::new(RING);
        let mut mono = StereoCapture::new(48_000, ring);
        let samples = vec![0.25f32; 962];
        mono.process(&samples, 1, &stop);
        let frame = read.pop().expect("one stereo frame from mono");
        for pair in frame.as_chunks::<2>().0 {
            assert!((pair[0] - 0.25).abs() < 1e-5);
            assert!((pair[1] - 0.25).abs() < 1e-5);
        }
    }

    #[test]
    fn device_audio_capture_reports_fatal_error_and_unrequested_worker_exit() {
        let stop = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let cap = DeviceAudioCapture::from_test_flags(stop.clone(), failed.clone(), finished.clone());
        assert!(!cap.failed());

        // Worker exiting without stop is reported as failed.
        finished.store(true, Ordering::Release);
        assert!(cap.failed());

        // Worker exiting after an explicit stop is not reported as failed.
        stop.store(true, Ordering::Release);
        assert!(!cap.failed());

        // A fatal cpal callback error is always reported as failed.
        failed.store(true, Ordering::Release);
        assert!(cap.failed());
    }
}
