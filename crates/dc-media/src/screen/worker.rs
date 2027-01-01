//! The screen share pipeline: capture -> BGRA frame -> letterbox to 4:2:0 -> H.264 (hardware first, openh264 mid-stream).
//! The structure follows Serein's `screen.rs` (`crates/discord-voice`, MIT OR Apache-2.0): a capture side that drops
//! frames it cannot use, one encode thread, a pacing gate before the readback so skipped frames cost nothing, and
//! rate changes folded into the encode loop. Transport, encryption and the epoch handshakes are not part of this crate.

#[cfg(any(windows, target_os = "linux"))]
use super::audio::AudioCapture;
use super::audio::AudioChunk;
#[cfg(any(windows, target_os = "linux"))]
use super::capture::stale_step;
use super::capture::{Capture, Frame};
#[cfg(any(windows, target_os = "linux"))]
use super::thumbnail_from;
use super::{LocalSink, Settings};
use crate::convert::{Chroma, PixelOrder, Raw, SourceMeta, downscale_rgba, to_yuv420_vec};
use crate::encode::{Backend, Config, Content, Encoder, Profile};
use crate::{EncodedFrame, Error, Layout, Picture, Result, VideoCodec, h264, rtp_ticks};
#[cfg(target_os = "macos")]
use std::sync::Condvar;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    mpsc,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The widest preview kept for the stream's uploaded thumbnail.
pub const PREVIEW_WIDTH: u32 = 640;
const PREVIEW_HEIGHT: u32 = 360;
/// A preview is only produced while someone is taking them.
const PREVIEW_ACTIVE: Duration = Duration::from_secs(2);
const PREVIEW_INTERVAL: Duration = Duration::from_millis(66);
/// A still desktop delivers no frames; the last one is repeated at this rate so viewers keep a live stream.
const IDLE_REPEAT: Duration = Duration::from_millis(500);
/// A keyframe request on a still desktop re-encodes the last frame after this long.
const KEYFRAME_WAIT: Duration = Duration::from_millis(100);
/// How long after `GraphicsCaptureItem::Closed` a still-existing window or display is re-checked before treating the
/// closure as an unexpected capture failure. A closing window can still return `true` from `IsWindow` briefly while
/// `DestroyWindow` finishes.
pub(super) const CLOSED_CONFIRM_GRACE: Duration = Duration::from_millis(250);
/// Poll interval while waiting out [`CLOSED_CONFIRM_GRACE`] so a user stop or a finishing `DestroyWindow` exits promptly.
const CLOSED_CONFIRM_POLL: Duration = Duration::from_millis(25);

/// Result of checking whether a running capture and its underlying window or display are still live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SourceState {
    /// Capture is running and the source is alive.
    Alive,
    /// The capture session closed while the underlying source still exists; wait out [`CLOSED_CONFIRM_GRACE`] to
    /// rule out a window that is mid-destruction.
    Closing,
    /// The shared window closed, the display went away, or the caller requested stop (normal quiet end).
    Closed,
    /// The system ended the capture session while the shared window or display still exists.
    Failed,
}

/// How a capture backend's close signal relates to the underlying window or display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ClosePolicy {
    /// True when the close signal itself already confirms the source ended (DXGI Desktop Duplication after
    /// `DUPLICATION_OUTPUT_GONE`, or Linux ScreenCast portal / PipeWire end). False for Windows Graphics Capture,
    /// where `GraphicsCaptureItem::Closed` can arrive while the window or display still exists.
    pub close_confirms_gone: bool,
    /// True when `source_exists` is checked while capture is open (Win32 `IsWindow` on a window handle).
    pub poll_source_while_open: bool,
}

/// Decides whether a capture is still live, waiting out window teardown, closed normally, or failed unexpectedly.
///
/// Matches the official client's `DesktopSourceEnd(endReason, errorCode)` distinction across modules 31595, 754712,
/// 616356 (`ApplicationStreamingStore`), and 596339: a normal source end (`errorCode == null`) stops quietly, whereas
/// an unexpected capture end while the source still exists transitions the share to failed.
pub(super) fn classify_source_state(
    stop_requested: bool,
    closed_event: bool,
    source_exists: bool,
    policy: ClosePolicy,
    closed_elapsed: Option<Duration>,
) -> SourceState {
    if stop_requested {
        return SourceState::Closed;
    }
    if !closed_event {
        return if policy.poll_source_while_open && !source_exists {
            SourceState::Closed
        } else {
            SourceState::Alive
        };
    }
    if policy.close_confirms_gone || !source_exists {
        return SourceState::Closed;
    }
    if closed_elapsed.is_some_and(|elapsed| elapsed >= CLOSED_CONFIRM_GRACE) {
        SourceState::Failed
    } else {
        SourceState::Closing
    }
}

fn source_kind(source: super::SourceId) -> &'static str {
    match source {
        super::SourceId::Window(_) => "window",
        super::SourceId::Display(_) => "display",
    }
}
/// Waiting for the capture to start covers the system consent prompt.
#[cfg(any(windows, target_os = "macos"))]
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// On Linux it covers the desktop's picker, which the portal keeps open for up to three minutes.
#[cfg(target_os = "linux")]
const START_TIMEOUT: Duration = Duration::from_secs(190);

fn codec_to_u8(codec: VideoCodec) -> u8 {
    match codec {
        VideoCodec::Hevc => 1,
        VideoCodec::Av1 => 2,
        _ => 0,
    }
}

fn u8_to_codec(raw: u8) -> VideoCodec {
    match raw {
        1 => VideoCodec::Hevc,
        2 => VideoCodec::Av1,
        _ => VideoCodec::H264,
    }
}

struct State {
    stop: Arc<AtomicBool>,
    source_closed: AtomicBool,
    finished: AtomicBool,
    keyframe: AtomicBool,
    bitrate: AtomicU32,
    backend: AtomicU8,
    requested_codec: AtomicU8,
    active_codec: AtomicU8,
    /// Failed hardware codec + 1 (`0` = none, `1` = H264, `2` = Hevc, `3` = Av1), read once by the transport.
    codec_failure: AtomicU8,
    fell_back: AtomicBool,
    captured: AtomicU64,
    /// Source pictures presented on the share's target cadence (`settings.fps`), including those skipped because
    /// the encoder or pacer was behind (`held` / `gpu_mode && pending`), replaced in `Handoff`, or dropped by
    /// `WindowDrop`. Idle repeats are not source pictures and do not increment this counter.
    delivered: AtomicU64,
    hdr_frames: AtomicU64,
    hdr_capable: AtomicBool,
    encoded: AtomicU64,
    error: Mutex<Option<String>>,
    preview: Mutex<Option<(u64, Picture)>>,
    /// The owner's own view of the share.
    local: Mutex<Option<LocalSink>>,
    /// Whether the owner's local stream preview tile is currently visible and requesting readbacks.
    local_preview_enabled: AtomicBool,
    /// Whether pictures handed to `local` are encoded in BT.709 (GPU NV12 at `height >= 720`).
    local_bt709: Arc<AtomicBool>,
    /// Microseconds since `origin` of the last `take_preview`.
    preview_taken: AtomicU64,
    /// When the pacing gate takes the next frame.
    cadence: Cadence,
    #[cfg(target_os = "macos")]
    frames: ScreenFrames,
    /// Independent pacing grid for [`Self::delivered`] so counting source pictures never shifts [`Self::cadence`]
    /// when GPU-direct or held frames are skipped before admission.
    delivered_cadence: Cadence,
    /// The network side is behind: frames are skipped before they are encoded, never after.
    held: AtomicBool,
    /// One picture in this many is not encoded (the sender's congestion window); 0 drops none.
    drop_every: AtomicU32,
    /// System audio capture (`AudioCapture`) failed to start while video capture kept running.
    soundshare_failed: AtomicBool,
    /// Milliseconds since `origin` when the last fresh frame arrived from the capturer.
    last_fresh_ms: AtomicU64,
    /// Whether the platform capturer explicitly reported an idle or suspended static source (macOS ScreenCaptureKit).
    source_idle: AtomicBool,
    #[cfg(windows)]
    capture_method: AtomicU8,
    origin: Instant,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct ScreenFrames {
    epoch: AtomicU64,
    pending: Mutex<PendingFrame>,
    ready: Condvar,
}

#[cfg(target_os = "macos")]
#[derive(Default)]
struct PendingFrame {
    hidden: bool,
    ended: bool,
    frame: Option<Frame>,
}

#[cfg(target_os = "macos")]
enum ScreenInput {
    Concealed(u64),
    Frame(Frame),
    Idle,
}

#[cfg(target_os = "macos")]
impl ScreenFrames {
    fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn wants_frame(&self, held: bool, paced: impl FnOnce() -> bool) -> bool {
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.frame.is_none() && (pending.hidden || (!held && paced()))
    }

    fn show(&self, frame: Frame) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.hidden = false;
        pending.frame = Some(frame);
        self.ready.notify_one();
    }

    fn conceal(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if !pending.hidden {
            pending.hidden = true;
            pending.frame = None;
            self.epoch.fetch_add(1, Ordering::AcqRel);
            self.ready.notify_one();
        }
    }

    fn end(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.ended = true;
        self.ready.notify_one();
    }

    fn receive(&self, epoch: u64, timeout: Duration) -> ScreenInput {
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let (mut pending, _) = self
            .ready
            .wait_timeout_while(pending, timeout, |pending| {
                !pending.ended && self.epoch() == epoch && pending.frame.is_none()
            })
            .unwrap_or_else(|e| e.into_inner());
        let current = self.epoch();
        if current != epoch {
            // Keep any resumed frame for the next call so the transition is always observed first.
            ScreenInput::Concealed(current)
        } else {
            pending
                .frame
                .take()
                .map_or(ScreenInput::Idle, ScreenInput::Frame)
        }
    }
}

impl State {
    fn frame_epoch(&self) -> u64 {
        #[cfg(target_os = "macos")]
        return self.frames.epoch();
        #[cfg(any(windows, target_os = "linux"))]
        return 0;
    }
}

#[cfg(windows)]
fn capture_method_to_u8(method: super::duplication::Method) -> u8 {
    match method {
        super::duplication::Method::GraphicsCapture => 0,
        super::duplication::Method::Duplication => 1,
        super::duplication::Method::GdiDisplay => 2,
        super::duplication::Method::WindowFallback => 3,
        super::duplication::Method::ExclusiveWindow => 4,
    }
}

#[cfg(all(test, windows))]
fn u8_to_capture_method(raw: u8) -> super::duplication::Method {
    match raw {
        1 => super::duplication::Method::Duplication,
        2 => super::duplication::Method::GdiDisplay,
        3 => super::duplication::Method::WindowFallback,
        4 => super::duplication::Method::ExclusiveWindow,
        _ => super::duplication::Method::GraphicsCapture,
    }
}

pub struct Worker {
    state: Arc<State>,
    thread: Option<JoinHandle<()>>,
    #[cfg(any(windows, target_os = "linux"))]
    _audio: Option<AudioCapture>,
    /// Mixes gravecord's own media into `_audio`'s sound, or keeps a silenced application's out; dropped after it.
    _app_audio: Option<super::app_audio::Pump>,
}

impl Worker {
    /// Starts sharing `settings.source`. `video` receives each encoded access unit on the encode thread; `audio` receives
    /// system audio chunks (never the microphone) on the audio thread, and only when `settings.audio` is on.
    /// Returns once capture is running, so a refusal (consent denied, source gone) is returned here.
    pub fn start(
        settings: Settings,
        video: impl FnMut(EncodedFrame) + Send + 'static,
        audio: impl FnMut(AudioChunk) + Send + 'static,
    ) -> Result<Self> {
        Self::start_at(settings, settings.bitrate, video, audio)
    }

    /// [`Self::start`] with the encoder opened at `bitrate` (held to the share's bounds) rather than the top rate: a
    /// hardware encoder sizes its buffers when it opens, so the first keyframe comes at the rate the sender starts at.
    pub fn start_at(
        settings: Settings,
        bitrate: u32,
        mut video: impl FnMut(EncodedFrame) + Send + 'static,
        audio: impl FnMut(AudioChunk) + Send + 'static,
    ) -> Result<Self> {
        Self::start_until_tagged(settings, bitrate, Arc::default(), move |_, frame| video(frame), audio)
    }

    /// Tags each frame so a sender can discard earlier pictures queued across a concealment.
    #[cfg(target_os = "macos")]
    pub fn start_at_tagged(
        settings: Settings,
        bitrate: u32,
        video: impl FnMut(u64, EncodedFrame) + Send + 'static,
        audio: impl FnMut(AudioChunk) + Send + 'static,
    ) -> Result<Self> {
        Self::start_until_tagged(settings, bitrate, Arc::default(), video, audio)
    }

    /// Start on a background thread. The picker can set the same stop
    /// flag while the OS is still waiting for a capture decision.
    pub fn start_until(
        settings: Settings,
        bitrate: u32,
        stop: Arc<AtomicBool>,
        mut video: impl FnMut(EncodedFrame) + Send + 'static,
        audio: impl FnMut(AudioChunk) + Send + 'static,
    ) -> Result<Self> {
        Self::start_until_tagged(settings, bitrate, stop, move |_, frame| video(frame), audio)
    }

    fn start_until_tagged(
        settings: Settings,
        bitrate: u32,
        stop: Arc<AtomicBool>,
        video: impl FnMut(u64, EncodedFrame) + Send + 'static,
        audio: impl FnMut(AudioChunk) + Send + 'static,
    ) -> Result<Self> {
        #[cfg(windows)]
        let policy = super::capture::CapturePolicy {
            recording: settings.overrides.clips_preset,
            ..super::capture::CapturePolicy::from_env()
        };
        #[cfg(not(windows))]
        let policy = ();
        Self::start_inner(settings, bitrate, stop, policy, video, audio)
    }

    #[cfg(all(test, windows))]
    pub(crate) fn start_with_policy(
        settings: Settings,
        stop: Arc<AtomicBool>,
        policy: super::capture::CapturePolicy,
        mut video: impl FnMut(EncodedFrame) + Send + 'static,
        audio: impl FnMut(AudioChunk) + Send + 'static,
    ) -> Result<Self> {
        Self::start_inner(
            settings,
            settings.bitrate,
            stop,
            policy,
            move |_, frame| video(frame),
            audio,
        )
    }

    fn start_inner(
        settings: Settings,
        bitrate: u32,
        stop: Arc<AtomicBool>,
        #[cfg(windows)] policy: super::capture::CapturePolicy,
        #[cfg(not(windows))] _policy: (),
        video: impl FnMut(u64, EncodedFrame) + Send + 'static,
        audio: impl FnMut(AudioChunk) + Send + 'static,
    ) -> Result<Self> {
        settings.validate()?;
        if stop.load(Ordering::Acquire) {
            return Err(Error::unavailable("Screen capture cancelled"));
        }
        let state = Arc::new(State {
            stop,
            source_closed: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            keyframe: AtomicBool::new(true),
            bitrate: AtomicU32::new(settings.clamp_bitrate(bitrate)),
            backend: AtomicU8::new(0),
            requested_codec: AtomicU8::new(codec_to_u8(settings.codec)),
            active_codec: AtomicU8::new(codec_to_u8(settings.codec)),
            codec_failure: AtomicU8::new(0),
            fell_back: AtomicBool::new(false),
            captured: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
            hdr_frames: AtomicU64::new(0),
            hdr_capable: AtomicBool::new(false),
            encoded: AtomicU64::new(0),
            error: Mutex::new(None),
            preview: Mutex::new(None),
            local: Mutex::new(None),
            local_preview_enabled: AtomicBool::new(true),
            local_bt709: Arc::new(AtomicBool::new(false)),
            preview_taken: AtomicU64::new(0),
            cadence: Cadence::new(settings.fps),
            #[cfg(target_os = "macos")]
            frames: ScreenFrames::default(),
            delivered_cadence: Cadence::new(settings.fps),
            held: AtomicBool::new(false),
            drop_every: AtomicU32::new(0),
            soundshare_failed: AtomicBool::new(false),
            last_fresh_ms: AtomicU64::new(0),
            source_idle: AtomicBool::new(false),
            #[cfg(windows)]
            capture_method: AtomicU8::new(0),
            origin: Instant::now(),
        });
        let (started_send, started) = mpsc::sync_channel::<Result<()>>(1);
        let worker = state.clone();
        #[cfg(windows)]
        let caller_desktop = super::gdi::ThreadDesktop::current();
        let thread = std::thread::Builder::new()
            .name("dc-media-screen".into())
            .spawn(move || {
                #[cfg(windows)]
                let _attached_desktop = caller_desktop.attach();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    #[cfg(windows)]
                    {
                        run(&worker, settings, policy, video, &started_send)
                    }
                    #[cfg(target_os = "macos")]
                    {
                        run(&worker, settings, video, audio, &started_send)
                    }
                    #[cfg(not(any(windows, target_os = "macos")))]
                    {
                        run(&worker, settings, video, &started_send)
                    }
                }))
                .unwrap_or_else(|_| Err(Error::failed("screen worker panicked")));
                if let Err(error) = result {
                    if !worker.stop.load(Ordering::Acquire) {
                        *worker.error.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(error.to_string());
                    }
                    let _ = started_send.try_send(Err(error));
                }
                worker.finished.store(true, Ordering::Release);
            })
            .map_err(|e| Error::failed(format!("screen worker could not start: {e}")))?;
        let worker = Self {
            state,
            thread: Some(thread),
            #[cfg(any(windows, target_os = "linux"))]
            _audio: None,
            _app_audio: None,
        };
        match started.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err(Error::unavailable("screen capture did not start in time"));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(Error::failed("screen worker ended"));
            }
        }
        if worker.state.stop.load(Ordering::Acquire) {
            return Err(Error::unavailable("Screen capture cancelled"));
        }
        #[cfg(any(windows, target_os = "linux"))]
        let worker = {
            let mut worker = worker;
            if settings.audio {
                let started = start_audio(settings.source, audio);
                worker._audio = started.capture;
                worker._app_audio = started.pump;
                if started.failed {
                    worker
                        .state
                        .soundshare_failed
                        .store(true, Ordering::Release);
                }
            }
            worker
        };
        Ok(worker)
    }

    /// Moves the target rate, held to the share's bounds. Applied before the next picture.
    pub fn set_bitrate(&self, bitrate: u32) {
        self.state.bitrate.store(bitrate, Ordering::Release);
    }

    /// Switches the encoder's output video codec live (e.g. when Discord's SFU sends `video_codec` in Op 4 or Op 14).
    ///
    /// Takes effect before the next encoded frame, tearing down the old encoder session first and starting on a
    /// keyframe. If a hardware HEVC/AV1 encoder fails to open, the worker falls back to H.264 and reports the failed
    /// codec via [`Self::take_codec_failure`].
    pub fn set_codec(&self, codec: VideoCodec) {
        let code = codec_to_u8(codec);
        if self.state.requested_codec.swap(code, Ordering::AcqRel) != code {
            self.state.keyframe.store(true, Ordering::Release);
        }
    }

    /// The video codec currently running on the encode thread.
    pub fn active_codec(&self) -> VideoCodec {
        u8_to_codec(self.state.active_codec.load(Ordering::Acquire))
    }

    /// Returns a hardware codec (HEVC or AV1) that failed to open or failed mid-stream and triggered fallback to H.264,
    /// clearing the latched value so the caller can send a single Op 14 `SessionUpdate` disabling that codec's encode.
    pub fn take_codec_failure(&self) -> Option<VideoCodec> {
        match self.state.codec_failure.swap(0, Ordering::AcqRel) {
            1 => Some(VideoCodec::H264),
            2 => Some(VideoCodec::Hevc),
            3 => Some(VideoCodec::Av1),
            _ => None,
        }
    }

    /// While held the capture skips frames before encoding them. The sender holds it while encoded pictures queue up
    /// behind its pacer: a picture dropped after encoding would break the viewers' reference chain until the next
    /// keyframe, one never encoded costs nothing but a lower rate for a moment.
    pub fn hold(&self, held: bool) {
        self.state.held.store(held, Ordering::Release);
    }

    /// Drops one picture in `interval` before it is encoded, at most every second one, for the sender's congestion
    /// window: the encoder's rate falls by the same share, so the pictures that go keep their quality. `None` drops
    /// none.
    pub fn drop_every(&self, interval: Option<u32>) {
        let interval = interval.map_or(0, |interval| interval.max(2));
        self.state.drop_every.store(interval, Ordering::Release);
    }

    /// Makes the next picture a keyframe: a viewer asked for one, or joined.
    pub fn force_keyframe(&self) {
        self.state.keyframe.store(true, Ordering::Release);
    }

    /// Hands each admitted picture to the local sink at the encoder's size and cadence. The already converted YUV
    /// planes are copied; the UI converts them on its worker and keeps only the newest frame. `None` stops it.
    pub fn set_local_sink(&self, sink: Option<LocalSink>) {
        *self.state.local.lock().unwrap_or_else(|e| e.into_inner()) = sink;
    }

    /// Gates local preview GPU->CPU readback and delivery (`false` while unfocused, occluded, or hidden).
    /// When `false`, zero NV12 staging copies or CPU readbacks occur on the encode thread.
    pub fn set_local_preview_enabled(&self, enabled: bool) {
        self.state
            .local_preview_enabled
            .store(enabled, Ordering::Release);
    }

    /// Shared flag reporting whether pictures delivered to `local` use HD BT.709 (`height >= 720` GPU NV12).
    pub fn local_bt709_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.state.local_bt709)
    }

    /// The newest preview (at most 640 wide, RGBA), once; `None` when there is nothing new. Calling this is what keeps
    /// previews being produced.
    pub fn take_preview(&self) -> Option<Picture> {
        self.state
            .preview_taken
            .store(micros(self.state.origin).max(1), Ordering::Release);
        self.state
            .preview
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .and_then(|(epoch, picture)| (epoch == self.state.frame_epoch()).then_some(picture))
    }

    /// Advances as soon as a screen or window is blanked or suspended.
    #[cfg(target_os = "macos")]
    pub fn frame_epoch(&self) -> u64 {
        self.state.frame_epoch()
    }

    /// Which encoder is running now; `None` before the first picture has been encoded.
    pub fn backend(&self) -> Option<Backend> {
        match self.state.backend.load(Ordering::Acquire) {
            1 => Some(Backend::Hardware),
            2 => Some(Backend::Software),
            _ => None,
        }
    }

    /// Whether a hardware encoder failed or stalled mid-stream and openh264 took over.
    pub fn fell_back(&self) -> bool {
        self.state.fell_back.load(Ordering::Acquire)
    }

    /// Whether system audio capture failed to start, or broke and is being opened again, while video capture kept
    /// running (`1001`).
    pub fn soundshare_failed(&self) -> bool {
        #[cfg(any(windows, target_os = "linux"))]
        if self
            ._audio
            .as_ref()
            .is_some_and(|audio| audio.finished() || audio.failing())
        {
            return true;
        }
        self.state.soundshare_failed.load(Ordering::Acquire)
    }

    /// Frames the capture API delivered that the pacing gate accepted.
    pub fn captured(&self) -> u64 {
        self.state.captured.load(Ordering::Acquire)
    }

    /// Source pictures delivered on the share's target cadence, including frames skipped while held or while the
    /// encoder was busy. Excludes idle repeats on a still screen.
    pub fn delivered(&self) -> u64 {
        self.state.delivered.load(Ordering::Acquire)
    }

    #[cfg(all(test, windows))]
    pub(crate) fn capture_method(&self) -> super::duplication::Method {
        u8_to_capture_method(self.state.capture_method.load(Ordering::Acquire))
    }

    /// How long has elapsed since the capturer delivered a fresh frame.
    pub fn stale_for(&self) -> Duration {
        let now_ms = self.state.origin.elapsed().as_millis() as u64;
        let last_ms = self.state.last_fresh_ms.load(Ordering::Acquire);
        Duration::from_millis(now_ms.saturating_sub(last_ms))
    }

    /// Whether the platform capturer explicitly reported that the source is idle/suspended rather than stalled.
    pub fn is_source_idle(&self) -> bool {
        self.state.source_idle.load(Ordering::Acquire)
    }

    /// Frames tonemapped from an HDR capture source.
    pub fn hdr_frames(&self) -> u64 {
        self.state.hdr_frames.load(Ordering::Acquire)
    }

    /// Whether capture initialized an HDR-capable session on the source display.
    pub fn hdr_capable(&self) -> bool {
        self.state.hdr_capable.load(Ordering::Acquire)
    }

    /// Access units handed to the `video` callback.
    pub fn encoded(&self) -> u64 {
        self.state.encoded.load(Ordering::Acquire)
    }

    /// The share ended, by error, because the source closed, or because it was stopped.
    pub fn finished(&self) -> bool {
        self.state.finished.load(Ordering::Acquire)
    }

    /// A finished share whose source closed (or that the caller stopped) is a normal stop. A worker failure leaves
    /// both flags unset and reports its error separately.
    pub fn source_closed(&self) -> bool {
        self.finished()
            && (self.state.source_closed.load(Ordering::Acquire)
                || self.state.stop.load(Ordering::Acquire))
    }

    /// Why the share ended by itself (source closed, capture or encoder failure), if it did.
    pub fn error(&self) -> Option<String> {
        self.state
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// A new capture on the same stream can start only once the old device
    /// and encoder have actually shut down. Run this off the transport loop.
    pub fn stop_for_replacement(mut self, timeout: Duration) -> bool {
        self.shutdown(timeout)
    }

    fn shutdown(&mut self, timeout: Duration) -> bool {
        let Some(thread) = self.thread.take() else {
            return true;
        };
        let started = Instant::now();
        self.state.stop.store(true, Ordering::Release);
        // Audio first: its thread calls back into user code.
        #[cfg(any(windows, target_os = "linux"))]
        {
            self._audio = None;
        }
        self._app_audio = None;
        let audio_ms = started.elapsed().as_millis() as u64;
        let stopped = join_within(thread, timeout);
        let elapsed_ms = started.elapsed().as_millis() as u64;
        if stopped {
            tracing::debug!(audio_ms, elapsed_ms, "screen capture stopped");
        } else {
            tracing::warn!(
                audio_ms,
                elapsed_ms,
                ?timeout,
                "screen capture shutdown not confirmed"
            );
        }
        *self.state.preview.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.state.local.lock().unwrap_or_else(|e| e.into_inner()) = None;
        crate::trim_scratch();
        stopped
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shutdown(STOP_TIMEOUT);
    }
}

/// How long stopping a share waits for its capture thread. A worker is dropped on the UI thread (Clips follows the
/// running game, a share ends), and closing a Windows Graphics Capture session is a call into the capture service
/// (`GraphicsCaptureSession::Close` -> `StopCapture`) that can stay unanswered: waiting for it without a limit froze the
/// whole window. A thread that has not stopped by then is left to finish on its own.
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

/// Only a successful join authorizes a replacement. Detach a thread that misses its deadline.
fn join_within(thread: JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !thread.is_finished() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    thread.join().is_ok()
}

/// Whose sound a share sends: for a shared window, only its process tree (the official `soundshareId`, the pid of
/// the window's process from `getPidFromDesktopSource` in module 253400, used when it is above 1, module 754712);
/// for a display (pid 1 in the official client) everything but this process tree. `None` means the whole machine.
fn soundshare_target(window_pid: Option<u32>, own: u32) -> Option<u32> {
    window_pid.filter(|&pid| pid > 1 && pid != own)
}

/// The process a share of `source` hears (`getPidFromDesktopSource`): a window's, through a store app's frame to the
/// app inside it; `None` for a display.
#[cfg(any(windows, target_os = "linux"))]
fn source_process(source: super::SourceId) -> Option<u32> {
    match source {
        #[cfg(windows)]
        super::SourceId::Window(handle) => super::soundshare::window_process(handle),
        #[cfg(not(windows))]
        super::SourceId::Window(handle) => super::enumerate::window_pid(handle),
        super::SourceId::Display(_) => None,
    }
}

/// A share's sound as it started: the capture, the pump mixing gravecord's own media into a whole-machine capture (for
/// a window, watching whether its application is silenced), and whether a capture was wanted and refused.
#[cfg(any(windows, target_os = "linux"))]
pub(super) struct AudioStart {
    pub(super) capture: Option<AudioCapture>,
    pub(super) pump: Option<super::app_audio::Pump>,
    pub(super) failed: bool,
}

#[cfg(any(windows, target_os = "linux"))]
impl AudioStart {
    const NONE: Self = Self {
        capture: None,
        pump: None,
        failed: false,
    };
}

/// Starts the sound of a share of `source`. A window's process tree that cannot be captured stays unheard (soundshare
/// failed, `1001`); the share never falls back to the whole machine, which would send every other application.
#[cfg(any(windows, target_os = "linux"))]
pub(super) fn start_audio(
    source: super::SourceId,
    audio: impl FnMut(AudioChunk) + Send + 'static,
) -> AudioStart {
    let pid = source_process(source);
    // A window without a process is the native 0: no soundshare id, so no sound at all, and no failure either.
    if cfg!(windows) && matches!(source, super::SourceId::Window(_)) && pid.is_none() {
        tracing::info!("stream audio: the shared window has no process to hear");
        return AudioStart::NONE;
    }
    let own = std::process::id();
    let target = soundshare_target(pid, own);
    let mut pump = None;
    let started = match target {
        #[cfg(windows)]
        Some(pid) => match super::app_audio::unless_silenced(pid, audio) {
            Ok((watching, audio)) => {
                pump = Some(watching);
                AudioCapture::start_process(pid, audio)
            }
            Err(_) => Err(Error::unavailable("system audio worker could not start")),
        },
        #[cfg(not(windows))]
        Some(pid) => AudioCapture::start_process(pid, audio),
        None if carries_app_audio(target, &super::audio::audio_selection(), &own_binary()) => {
            match super::app_audio::merge(audio) {
                Ok((merging, loopback)) => {
                    pump = Some(merging);
                    AudioCapture::start(loopback)
                }
                Err(_) => Err(Error::unavailable("system audio worker could not start")),
            }
        }
        None => AudioCapture::start(audio),
    };
    // What the target is, for the log either way: a capture that starts can still hear nothing.
    #[cfg(windows)]
    let (image, access) = (
        target.and_then(super::soundshare::image_name),
        target.map(super::soundshare::access),
    );
    #[cfg(not(windows))]
    let (image, access): (Option<String>, Option<()>) = (None, None);
    match started {
        Ok(capture) => {
            tracing::info!(window_pid = ?pid, target = ?target, ?image, ?access, "stream audio capture started");
            AudioStart {
                capture: Some(capture),
                pump,
                failed: false,
            }
        }
        Err(error) => {
            tracing::warn!(window_pid = ?pid, target = ?target, ?image, ?access, %error, "stream audio capture did not start");
            AudioStart {
                failed: true,
                ..AudioStart::NONE
            }
        }
    }
}

/// Whether a share's sound includes what gravecord plays itself (a video, a voice message, a UI sound; never the call
/// or the soundboard, which do not write it). The desktop client's whole-screen soundshare excludes only the process
/// tree of its voice engine, so its browser-side media is heard (`discord_voice.node`: process loopback with
/// `GetCurrentProcessId()` and mode 1, exclude, when the soundshare pid is 1). A shared window of another
/// application captures only that application's tree, so nothing of gravecord's goes in. On Linux gravecord is
/// never captured from the system, so it is added when the application choice takes it.
fn carries_app_audio(
    target: Option<u32>,
    selection: &super::audio::AudioSelection,
    own_binary: &str,
) -> bool {
    if target.is_some() {
        return false;
    }
    if cfg!(target_os = "linux") {
        selection.takes(own_binary)
    } else {
        true
    }
}

/// This executable's file name, as an application choice names it (and as the Linux capture leaves it out).
fn own_binary() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|path| Some(path.file_name()?.to_str()?.to_owned()))
        .unwrap_or_default()
}

fn micros(origin: Instant) -> u64 {
    origin.elapsed().as_micros() as u64
}

/// The pacing gate's clock: frames are taken on a fixed grid of `1 / fps`, not "an interval after the last one".
///
/// A monitor refreshes faster than the share (144 or 165 Hz against 60 fps) and Windows Graphics Capture hands over
/// a frame per refresh. Measuring from the last accepted frame took every third frame of a 144 Hz display, 48 fps
/// with every interval 20.8 ms, and 55 fps from a 165 Hz one. On a grid the gate takes the first frame at or after each
/// due time, so the share runs at its rate (`cadence_keeps_the_rate_of_faster_sources`). A source that falls behind,
/// or a still desktop, restarts the grid instead of bursting to catch up.
struct Cadence {
    interval: u64,
    /// Microseconds since the worker's origin when the next frame is due; 0 before the first.
    due: AtomicU64,
}

impl Cadence {
    fn new(fps: u32) -> Self {
        Self {
            interval: 1_000_000 / u64::from(fps.max(1)),
            due: AtomicU64::new(0),
        }
    }

    /// Whether a frame that arrived at `now` (microseconds, never 0) is taken.
    fn admit(&self, now: u64) -> bool {
        let due = self.due.load(Ordering::Acquire);
        // A frame up to an eighth of an interval early still counts: a source at exactly the share's rate jitters
        // around the grid and must not lose every other frame.
        if due != 0 && now + self.interval / 8 < due {
            return false;
        }
        let next = if due == 0 || now >= due + self.interval {
            now + self.interval
        } else {
            due + self.interval
        };
        self.due.store(next, Ordering::Release);
        true
    }
}

fn drain_pending_outputs(
    state: &State,
    encoder: &mut Encoder,
    video: &mut impl FnMut(EncodedFrame),
    last_encoded: &mut Instant,
    stats: &mut ShareStats,
    last_out: &mut Option<Duration>,
) -> Result<()> {
    while let Some(out) = encoder.take_pending_output()? {
        state.encoded.fetch_add(1, Ordering::AcqRel);
        stats.drained(out.data.len(), out.keyframe, Instant::now());
        // Stamped with the capture time of the picture it encodes, never the time it came out: a drained output
        // stamped "now" sits a frame or two late against its neighbours and the viewer's playout judders.
        video(EncodedFrame {
            data: out.data,
            keyframe: out.keyframe,
            timestamp: rtp_ticks(out_time(out.at, last_out)),
            codec: encoder.codec(),
        });
        *last_encoded = Instant::now();
    }
    Ok(())
}

/// The time an output is sent with: its picture's, held strictly after the previous output's so the RTP timestamps
/// rise even if an encoder hands a time back out of order.
fn out_time(at: Duration, last: &mut Option<Duration>) -> Duration {
    let at = rising(at, *last);
    *last = Some(at);
    at
}

/// The capture time a picture is encoded with: its own, held strictly after the previous picture's so RTP timestamps
/// never go back (a repeat is stamped with the time it is made).
fn rising(captured: Duration, previous: Option<Duration>) -> Duration {
    match previous {
        Some(previous) if captured <= previous => previous + Duration::from_micros(1),
        _ => captured,
    }
}

fn gop_override_for(settings: &Settings) -> Option<u32> {
    settings.overrides.keyframe_interval_ms.map(|ms| {
        if ms == 0 {
            0
        } else {
            ((u64::from(settings.fps) * ms + 500) / 1000).clamp(1, u64::from(u32::MAX)) as u32
        }
    })
}

fn open_encoder(
    capture: &Capture,
    config: Config,
    bitrate: u32,
    gop_override: Option<u32>,
    clips_preset: bool,
) -> Result<Encoder> {
    #[cfg(windows)]
    {
        Encoder::new_with_d3d11_preset(
            Config { bitrate, ..config },
            gop_override,
            capture.adapter_luid(),
            capture.adapter_vendor(),
            None,
            clips_preset,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (capture, clips_preset);
        Encoder::new_with_gop(Config { bitrate, ..config }, gop_override)
    }
}

/// The capture surface depends on the output size and pixel format, not
/// the codec. Keep it running while reopening a compatible encoder. Switching
/// to BGRA even briefly would queue a CPU frame during Media Foundation startup.
#[cfg(any(windows, test))]
fn reopen_capture(
    was_direct: bool,
    wants_direct: bool,
    configure: impl FnOnce(bool) -> bool,
) -> bool {
    match (was_direct, wants_direct) {
        (true, true) => true,
        (false, false) => false,
        (false, true) => configure(true),
        (true, false) => {
            configure(false);
            false
        }
    }
}

/// A CPU picture already in flight when NV12 capture started is not a
/// conversion failure. An idle repeat is stamped with now, so a still source
/// can fall back and answer a keyframe request even if it never sends NV12.
#[cfg(any(windows, test))]
fn superseded_cpu_frame(
    direct_since: Option<Instant>,
    captured_at: Instant,
    is_texture: bool,
) -> bool {
    !is_texture && direct_since.is_some_and(|since| captured_at < since)
}

fn record_source_delivery(
    ready: bool,
    stop: bool,
    delivered_cadence: &Cadence,
    delivered: &AtomicU64,
    now: u64,
) {
    if ready && !stop && delivered_cadence.admit(now) {
        delivered.fetch_add(1, Ordering::AcqRel);
    }
}

fn should_admit_frame(
    ready: bool,
    stop: bool,
    held: bool,
    gpu_mode: bool,
    pending: bool,
    cadence: &Cadence,
    now: u64,
) -> bool {
    if !ready || stop || held || (gpu_mode && pending) {
        return false;
    }
    cadence.admit(now)
}

fn run(
    state: &Arc<State>,
    settings: Settings,
    #[cfg(windows)] policy: super::capture::CapturePolicy,
    mut video: impl FnMut(u64, EncodedFrame),
    #[cfg(target_os = "macos")] audio: impl FnMut(AudioChunk) + Send + 'static,
    started: &mpsc::SyncSender<Result<()>>,
) -> Result<()> {
    let _unthrottled = crate::throttle::Guard::acquire();
    tracing::debug!(
        source = source_kind(settings.source),
        width = settings.width,
        height = settings.height,
        fps = settings.fps,
        "screen capture worker starting"
    );
    #[cfg(any(windows, target_os = "linux"))]
    let (frames_send, frames) = mpsc::sync_channel::<Frame>(1);
    #[cfg(any(windows, target_os = "linux"))]
    let handoff = Arc::new(Handoff::default());
    // Hold frame admission briefly on Windows until the GPU-direct encoder check completes so the first frame skips
    // full-resolution staging allocation when zero-copy NV12 mode activates.
    let ready = Arc::new(AtomicBool::new(!cfg!(windows)));
    let gpu_active = Arc::new(AtomicBool::new(false));
    // A source looked at on a clock is asked about whether it changed or not; what it delivered is what arrives.
    #[cfg(windows)]
    let polled = false;
    #[cfg(target_os = "linux")]
    let polled = super::capture::read_directly(settings.source);
    #[cfg(any(windows, target_os = "linux"))]
    let make_want = || {
        let gate = state.clone();
        let ready_gate = ready.clone();
        let gpu_gate = gpu_active.clone();
        let pending_gate = handoff.clone();
        move || {
            let ready = ready_gate.load(Ordering::Acquire);
            let stop = gate.stop.load(Ordering::Acquire);
            let now = micros(gate.origin).max(1);
            if !polled {
                record_source_delivery(
                    ready,
                    stop,
                    &gate.delivered_cadence,
                    &gate.delivered,
                    now,
                );
            }
            should_admit_frame(
                ready,
                stop,
                gate.held.load(Ordering::Acquire),
                gpu_gate.load(Ordering::Acquire),
                pending_gate.has_pending(),
                &gate.cadence,
                now,
            )
        }
    };
    #[cfg(any(windows, target_os = "linux"))]
    let make_deliver = || {
        let delivered = state.clone();
        let newer = handoff.clone();
        let send = frames_send.clone();
        move |frame: Frame| {
            delivered.captured.fetch_add(1, Ordering::AcqRel);
            if polled {
                delivered.delivered.fetch_add(1, Ordering::AcqRel);
            }
            if frame.hdr {
                delivered.hdr_frames.fetch_add(1, Ordering::AcqRel);
            }
            newer.deliver(frame, &send);
        }
    };
    #[cfg(target_os = "macos")]
    let (want, deliver, set_closed) = {
        let gate = state.clone();
        let ready_gate = ready.clone();
        let gpu_gate = gpu_active.clone();
        let want = move || {
            let _ = (&ready_gate, &gpu_gate);
            let stop = gate.stop.load(Ordering::Acquire);
            let now = micros(gate.origin).max(1);
            record_source_delivery(
                true,
                stop,
                &gate.delivered_cadence,
                &gate.delivered,
                now,
            );
            if stop {
                return false;
            }
            let held = gate.held.load(Ordering::Acquire);
            let paced = || gate.cadence.admit(now);
            gate.frames.wants_frame(held, paced)
        };
        let delivered = state.clone();
        let deliver = move |frame: Frame| {
            delivered.source_idle.store(false, Ordering::Release);
            delivered.captured.fetch_add(1, Ordering::AcqRel);
            if frame.hdr {
                delivered.hdr_frames.fetch_add(1, Ordering::AcqRel);
            }
            delivered.frames.show(frame);
        };
        let ended = state.clone();
        let set_closed = move || {
            ended.frames.end();
        };
        (want, deliver, set_closed)
    };
    // Close events are recorded by `Capture` and classified on this worker loop via `source_state` so a
    // `GraphicsCaptureItem::Closed` on a still-existing window or display is not mistaken for a normal stop.
    #[cfg(any(windows, target_os = "linux"))]
    let on_closed = || {};
    // Declared BEFORE `last_frame` and `encoder` so reverse declaration drop order ALWAYS releases `encoder` (which
    // borrows `capture`'s `IMFDXGIDeviceManager`) and any pooled GPU `last_frame` strictly before `capture` drops.
    #[cfg(windows)]
    let mut capture = Capture::prepare_with_policy(
        super::capture::StartParams {
            source: settings.source,
            cursor: settings.cursor,
            fps: settings.fps,
            policy,
        },
        &state.stop,
        make_want(),
        make_deliver(),
        on_closed,
    )?;
    #[cfg(target_os = "linux")]
    let capture = Capture::start(
        settings.source,
        settings.cursor,
        settings.fps,
        &state.stop,
        make_want(),
        make_deliver(),
        on_closed,
    )?;
    #[cfg(target_os = "macos")]
    let (capture, audio_failed) = {
        let concealed = state.clone();
        Capture::start(
            settings,
            want,
            deliver,
            move |is_concealed| {
                concealed.source_idle.store(true, Ordering::Release);
                if is_concealed {
                    concealed.frames.conceal();
                }
            },
            set_closed,
            audio,
        )?
    };
    #[cfg(target_os = "macos")]
    state
        .soundshare_failed
        .store(audio_failed, Ordering::Release);
    #[cfg(windows)]
    state.capture_method.store(
        capture_method_to_u8(capture.method()),
        Ordering::Release,
    );
    #[cfg(any(windows, target_os = "linux"))]
    state
        .hdr_capable
        .store(capture.hdr_capable(), Ordering::Release);
    let clips_preset = settings.overrides.clips_preset;
    let mut active_codec = u8_to_codec(state.requested_codec.load(Ordering::Acquire));
    state
        .active_codec
        .store(codec_to_u8(active_codec), Ordering::Release);
    let base_config = Config {
        codec: active_codec,
        width: settings.width,
        height: settings.height,
        fps: settings.fps,
        bitrate: settings.bitrate,
        max_bytes: h264::MAX_ACCESS_UNIT,
        profile: if clips_preset {
            Profile::High
        } else {
            Profile::Main
        },
        content: Content::Screen,
    };
    let gop_override = gop_override_for(&settings);
    let yuv_len = settings.width as usize * settings.height as usize * 3 / 2;
    let mut yuv: Vec<u8> = Vec::new();
    let mut last_frame: Option<Frame> = None;
    // Whether this share ever showed a picture. `last_frame` is dropped after a failed readback, this is not.
    #[cfg(windows)]
    let mut delivered_once = false;
    let mut encoder: Option<Encoder> = None;
    #[cfg(windows)]
    let mut gpu_mode = false;
    #[cfg(windows)]
    let mut direct_since = None;
    let record_codec_failure = |state: &State, failed: VideoCodec| {
        if failed != VideoCodec::H264 {
            state
                .codec_failure
                .store(codec_to_u8(failed) + 1, Ordering::Release);
            // Another codec asked for in the meantime is the one to open next.
            let _ = state.requested_codec.compare_exchange(
                codec_to_u8(failed),
                codec_to_u8(VideoCodec::H264),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            state
                .active_codec
                .store(codec_to_u8(VideoCodec::H264), Ordering::Release);
            state.keyframe.store(true, Ordering::Release);
        }
    };
    #[cfg(windows)]
    {
        if super::capture::gpu_encode_enabled()
            && let Some(manager_raw) = capture.d3d11_manager_raw()
        {
            let bitrate = settings.clamp_bitrate(state.bitrate.load(Ordering::Acquire));
            match Encoder::new_with_d3d11_preset(
                Config {
                    codec: active_codec,
                    bitrate,
                    ..base_config
                },
                gop_override,
                capture.adapter_luid(),
                capture.adapter_vendor(),
                Some(manager_raw),
                clips_preset,
            ) {
                Ok(mut enc) => {
                    if enc.uses_d3d11()
                        && capture.set_gpu_output(Some((settings.width, settings.height)))
                    {
                        gpu_mode = true;
                        gpu_active.store(true, Ordering::Release);
                        state.local_bt709.store(
                            crate::picture::is_hd_bt709(settings.height),
                            Ordering::Release,
                        );
                        tracing::info!(
                            codec = active_codec.label(),
                            width = settings.width,
                            height = settings.height,
                            clips_preset,
                            bt709 = crate::picture::is_hd_bt709(settings.height),
                            separate_encode_device = capture.uses_separate_encode_device(),
                            "enabled zero-copy GPU WGC -> NV12 -> Media Foundation encode"
                        );
                    } else if enc.uses_d3d11() {
                        let _ = enc.disable_d3d11();
                    }
                    encoder = Some(enc);
                }
                Err(error) => {
                    tracing::debug!(
                        codec = active_codec.label(),
                        "D3D11 hardware encoder startup unavailable ({error}); trying fallback"
                    );
                    if active_codec != VideoCodec::H264 {
                        record_codec_failure(state, active_codec);
                        active_codec = VideoCodec::H264;
                    }
                }
            }
        }
        if state.stop.load(Ordering::Acquire) {
            return Err(Error::unavailable("Screen capture cancelled"));
        }
        ready.store(true, Ordering::Release);
        capture.begin_frames()?;
        tracing::info!(
            method = ?capture.method(),
            border_required = ?capture.border_required(),
            "screen capture started"
        );
    }
    #[cfg(not(windows))]
    tracing::info!(
        source = source_kind(settings.source),
        width = settings.width,
        height = settings.height,
        fps = settings.fps,
        "screen capture started"
    );
    let _ = started.try_send(Ok(()));

    let mut last_encoded = Instant::now();
    let mut last_preview = Instant::now() - PREVIEW_INTERVAL;
    // Standalone clips have no stream tile. Don't allocate an upload thumbnail
    // or its GPU readback surfaces until someone actually calls take_preview.
    let mut initial_preview_sent = clips_preset;
    let mut initial_preview_attempts: u8 = 0;
    let mut keyframe_wait: Option<Instant> = None;
    let mut stats = ShareStats::new();
    let mut trace = WorkerTrace::default();
    let mut last_at: Option<Duration> = None;
    let mut last_out: Option<Duration> = None;
    #[cfg(any(windows, target_os = "linux"))]
    let epoch = 0;
    #[cfg(target_os = "macos")]
    let mut epoch = 0;
    // The last fresh frame and the stale-source steps taken since.
    let mut last_fresh = Instant::now();
    #[cfg(any(windows, target_os = "linux"))]
    let recovery = |elapsed, taken, _opening: bool| {
        #[cfg(windows)]
        if _opening && matches!(settings.source, super::SourceId::Window(_)) {
            return super::capture::opening_window_step(elapsed, taken);
        }
        stale_step(elapsed, taken)
    };
    #[cfg(any(windows, target_os = "linux"))]
    let mut stale_taken = 0u32;
    #[cfg(windows)]
    let mut wgc_silent = super::capture::WgcSilentTimer::default();
    #[cfg(windows)]
    let mut black_watch =
        super::black_frame::BlackFrameWatch::new(settings.source, capture.method());
    #[cfg(windows)]
    let mut black_probe: Option<mpsc::Receiver<super::black_frame::ProbeOutcome>> = None;
    #[cfg(windows)]
    let mut exclusive = super::exclusive::ExclusiveWatch::new(settings.source);
    #[cfg(windows)]
    let mut keep_shown = super::keep_shown::KeepShown::default();
    let mut window = WindowDrop::default();

    while !state.stop.load(Ordering::Acquire) {
        capture.pump_events();
        match capture.source_state(state.stop.load(Ordering::Acquire)) {
            SourceState::Alive => {}
            SourceState::Closing => {
                std::thread::sleep(CLOSED_CONFIRM_POLL);
                continue;
            }
            SourceState::Closed => {
                if !state.stop.load(Ordering::Acquire) {
                    #[cfg(target_os = "macos")]
                    let reason = capture
                        .ended_reason()
                        .unwrap_or_else(|| "The shared window or display was closed".to_owned());
                    #[cfg(not(target_os = "macos"))]
                    let reason = "The shared window or display was closed".to_owned();
                    *state.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
                    state.source_closed.store(true, Ordering::Release);
                }
                break;
            }
            SourceState::Failed => {
                #[cfg(target_os = "macos")]
                let reason = capture.ended_reason().unwrap_or_else(|| {
                    "Screen capture ended while the shared source still exists".to_owned()
                });
                #[cfg(not(target_os = "macos"))]
                let reason = "Screen capture ended while the shared source still exists".to_owned();
                tracing::warn!(
                    source = source_kind(settings.source),
                    captured = state.captured.load(Ordering::Relaxed),
                    encoded = state.encoded.load(Ordering::Relaxed),
                    reason = %reason,
                    "screen capture ended while the shared source still exists"
                );
                return Err(Error::unavailable(reason));
            }
        }
        let timeout = if keyframe_wait.is_some() {
            KEYFRAME_WAIT
        } else {
            Duration::from_millis(50)
        };
        #[cfg(any(windows, target_os = "linux"))]
        let Ok(fresh) = handoff.take(&frames, timeout) else {
            break;
        };
        #[cfg(target_os = "macos")]
        let fresh = match state.frames.receive(epoch, timeout) {
            ScreenInput::Frame(frame) => Some(frame),
            ScreenInput::Idle => None,
            ScreenInput::Concealed(current) => {
                epoch = current;
                // Delayed VideoToolbox output must go with the captured pixels it refers to.
                encoder = None;
                state.keyframe.store(true, Ordering::Release);
                initial_preview_sent = false;
                last_preview = Instant::now() - PREVIEW_INTERVAL;
                Some(black_frame())
            }
        };
        capture.pump_events();
        if state.stop.load(Ordering::Acquire) {
            break;
        }
        if epoch != state.frame_epoch() {
            continue;
        }
        match capture.source_state(false) {
            SourceState::Alive => {}
            SourceState::Closing => {
                std::thread::sleep(CLOSED_CONFIRM_POLL);
                continue;
            }
            SourceState::Closed => {
                #[cfg(target_os = "macos")]
                let reason = capture
                    .ended_reason()
                    .unwrap_or_else(|| "The shared window or display was closed".to_owned());
                #[cfg(not(target_os = "macos"))]
                let reason = "The shared window or display was closed".to_owned();
                *state.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
                state.source_closed.store(true, Ordering::Release);
                break;
            }
            SourceState::Failed => {
                #[cfg(target_os = "macos")]
                let reason = capture.ended_reason().unwrap_or_else(|| {
                    "Screen capture ended while the shared source still exists".to_owned()
                });
                #[cfg(not(target_os = "macos"))]
                let reason = "Screen capture ended while the shared source still exists".to_owned();
                tracing::warn!(
                    source = source_kind(settings.source),
                    captured = state.captured.load(Ordering::Relaxed),
                    encoded = state.encoded.load(Ordering::Relaxed),
                    reason = %reason,
                    "screen capture ended while the shared source still exists"
                );
                return Err(Error::unavailable(reason));
            }
        }
        #[cfg(windows)]
        if let Some(frame) = fresh.as_ref()
            && let Some(gpu) = frame.gpu.as_ref()
            && !super::capture::gpu_frame_belongs_to_capture(gpu.capture_id, capture.id())
        {
            // Stale GPU frame from a torn-down capture device: drop before touching `last_frame`, sampler, or encoder.
            continue;
        }
        #[cfg(windows)]
        {
            let now = Instant::now();
            if let Some(class) = capture.poll_gpu_black_sample() {
                black_watch.record_sample(class, now);
                exclusive.record_sample(class);
            }
            if let Some(frame) = fresh.as_ref()
                && (black_watch.should_sample(now) || exclusive.should_sample(now))
            {
                if let Some(gpu) = frame.gpu.as_ref() {
                    if capture.queue_gpu_black_sample(gpu, frame.width, frame.height) {
                        black_watch.mark_sample_started(now);
                        exclusive.mark_sample_started(now);
                    }
                } else {
                    let class =
                        super::black_frame::classify_bgra(&frame.data, frame.width, frame.height);
                    black_watch.mark_sample_started(now);
                    black_watch.record_sample(class, now);
                    exclusive.mark_sample_started(now);
                    exclusive.record_sample(class);
                }
            }
            let held = state.held.load(Ordering::Acquire);
            if let Some((handle, identity)) = capture.window() {
                // A recording is always of a game.
                exclusive.set_game(
                    policy.recording || super::last_look::is_game(handle, identity),
                );
                if !policy.recording && !held {
                    keep_shown.poll(now, handle, identity);
                }
            }
            exclusive.record_rate(now, fresh.is_some(), held);
            if let Some(switch) = exclusive.poll(
                now,
                capture.method(),
                || capture.exclusive_gate(policy.recording),
                capture.exclusive_ended(),
            ) {
                drop(fresh);
                ready.store(false, Ordering::Release);
                if gpu_mode {
                    gpu_mode = false;
                    gpu_active.store(false, Ordering::Release);
                    capture.set_gpu_output(None);
                }
                encoder = None;
                last_frame = None;
                capture.stop_delivery();
                handoff.drain(&frames);
                // Leaving goes back to the method before. If the monitor is refused, the chain does the same.
                capture.replace(
                    switch,
                    super::capture::StartParams {
                        source: settings.source,
                        cursor: settings.cursor,
                        fps: settings.fps,
                        policy,
                    },
                    &state.stop,
                    make_want(),
                    make_deliver(),
                    on_closed,
                )?;
                let method = capture.method();
                exclusive.switched(Instant::now(), switch.to, method);
                state
                    .capture_method
                    .store(capture_method_to_u8(method), Ordering::Release);
                state
                    .hdr_capable
                    .store(capture.hdr_capable(), Ordering::Release);
                state.keyframe.store(true, Ordering::Release);
                stale_taken = 0;
                last_fresh = Instant::now();
                wgc_silent.reset();
                // Inactive unless graphics capture runs again.
                black_watch = super::black_frame::BlackFrameWatch::new(settings.source, method);
                black_probe = None;
                ready.store(true, Ordering::Release);
                continue;
            }
        }
        #[cfg(windows)]
        {
            let now = Instant::now();
            if !black_watch.is_active() {
                if !exclusive.settled(now) {
                    capture.clear_black_sample();
                }
                black_probe = None;
            } else {
                let held_now = state.held.load(Ordering::Acquire);
                let alive = capture.is_source_alive();
                let hidden = capture.is_source_hidden();
                let probe_done = match black_probe.as_ref().map(mpsc::Receiver::try_recv) {
                    Some(Ok(outcome)) => {
                        black_probe = None;
                        Some(outcome)
                    }
                    Some(Err(mpsc::TryRecvError::Disconnected)) => {
                        black_probe = None;
                        Some(super::black_frame::ProbeOutcome::Unavailable)
                    }
                    Some(Err(mpsc::TryRecvError::Empty)) | None => None,
                };
                if let Some(outcome) = probe_done {
                    match black_watch.finish_probe(outcome, alive, hidden, held_now) {
                        super::black_frame::ProbeDecision::Switch {
                            attempt,
                            sub_method,
                        } => {
                            drop(fresh);
                            ready.store(false, Ordering::Release);
                            if gpu_mode {
                                gpu_mode = false;
                                gpu_active.store(false, Ordering::Release);
                                capture.set_gpu_output(None);
                            }
                            encoder = None;
                            last_frame = None;
                            capture.stop_delivery();
                            handoff.drain(&frames);
                            capture.replace_with_fallback(
                                super::capture::StartParams {
                                    source: settings.source,
                                    cursor: settings.cursor,
                                    fps: settings.fps,
                                    policy,
                                },
                                super::black_frame::FALLBACK_REASON,
                                &state.stop,
                                make_want(),
                                make_deliver(),
                                on_closed,
                            )?;
                            state.capture_method.store(
                                capture_method_to_u8(capture.method()),
                                Ordering::Release,
                            );
                            state
                                .hdr_capable
                                .store(capture.hdr_capable(), Ordering::Release);
                            state.keyframe.store(true, Ordering::Release);
                            stale_taken = 0;
                            last_fresh = Instant::now();
                            wgc_silent.reset();
                            black_watch.disarm();
                            tracing::info!(
                                source = "window",
                                outcome = "switched",
                                to = ?capture.method(),
                                probe = sub_method,
                                reason = super::black_frame::FALLBACK_REASON,
                                attempt,
                                "WGC black-frame fallback outcome"
                            );
                            ready.store(true, Ordering::Release);
                            continue;
                        }
                        super::black_frame::ProbeDecision::StayWgc {
                            attempt,
                            remaining_probes,
                        } => {
                            tracing::info!(
                                source = "window",
                                outcome = "stayed_wgc",
                                probe = outcome.label(),
                                attempt,
                                remaining_probes,
                                "WGC black-frame fallback outcome"
                            );
                            if !black_watch.is_active() {
                                capture.clear_black_sample();
                            }
                        }
                        super::black_frame::ProbeDecision::Ignore => {}
                    }
                }
                if let super::black_frame::WatchAction::Probe {
                    attempt,
                    black_ms,
                    samples,
                    last_class,
                } = black_watch.tick(now, alive, hidden, held_now)
                {
                    if attempt == 1 {
                        tracing::info!(
                            source = "window",
                            black_ms,
                            samples,
                            kind = last_class.label(),
                            monitor = exclusive.last_look(),
                            "WGC window picture stayed black; probing fallback"
                        );
                    } else {
                        tracing::debug!(
                            source = "window",
                            attempt,
                            black_ms,
                            samples,
                            kind = last_class.label(),
                            "WGC window picture still black; retrying fallback probe"
                        );
                    }
                    black_probe = capture.start_window_fallback_probe(policy, &state.stop);
                    if black_probe.is_none()
                        && let super::black_frame::ProbeDecision::StayWgc {
                            attempt,
                            remaining_probes,
                        } = black_watch.finish_probe(
                            super::black_frame::ProbeOutcome::Unavailable,
                            alive,
                            hidden,
                            held_now,
                        )
                    {
                        tracing::info!(
                            source = "window",
                            outcome = "stayed_wgc",
                            probe = "unavailable",
                            attempt,
                            remaining_probes,
                            "WGC black-frame fallback outcome"
                        );
                        if !black_watch.is_active() {
                            capture.clear_black_sample();
                        }
                    }
                }
            }
        }
        let mut publish = |frame| {
            if epoch == state.frame_epoch() {
                video(epoch, frame);
            }
        };
        // A new picture is stamped with its capture time; a repeat of the last one with now.
        let captured_at = fresh.as_ref().map_or_else(Instant::now, |frame| frame.at);
        let frame = match fresh {
            Some(frame) => {
                if trace.record_first_frame() {
                    tracing::info!(
                        width = frame.width,
                        height = frame.height,
                        "screen capture first frame received"
                    );
                }
                keyframe_wait = None;
                last_fresh = Instant::now();
                state
                    .last_fresh_ms
                    .store(state.origin.elapsed().as_millis() as u64, Ordering::Release);
                #[cfg(any(windows, target_os = "linux"))]
                {
                    stale_taken = 0;
                }
                #[cfg(windows)]
                {
                    wgc_silent.reset();
                    delivered_once = true;
                }
                last_frame = Some(frame);
                if !window.fresh(state.drop_every.load(Ordering::Acquire)) {
                    continue;
                }
                last_frame.as_mut()
            }
            None => {
                if let Some(enc) = encoder.as_mut() {
                    if let Err(error) = drain_pending_outputs(
                        state,
                        enc,
                        &mut publish,
                        &mut last_encoded,
                        &mut stats,
                        &mut last_out,
                    ) {
                        if active_codec != VideoCodec::H264 {
                            tracing::warn!(
                                codec = active_codec.label(),
                                "hardware encoder pending output failed ({error}); falling back to H.264"
                            );
                            encoder = None;
                            #[cfg(windows)]
                            if gpu_mode {
                                gpu_mode = false;
                                gpu_active.store(false, Ordering::Release);
                                capture.set_gpu_output(None);
                            }
                            record_codec_failure(state, active_codec);
                            active_codec = VideoCodec::H264;
                            continue;
                        }
                        return Err(error);
                    }
                    #[cfg(windows)]
                    {
                        capture.poll_encode_releases();
                        if gpu_mode && !enc.uses_d3d11() {
                            gpu_mode = false;
                            gpu_active.store(false, Ordering::Release);
                            capture.set_gpu_output(None);
                        }
                    }
                }
                // Held frames are skipped on purpose; only a source that stopped delivering is stale.
                #[cfg(any(windows, target_os = "linux"))]
                {
                    let held_now = state.held.load(Ordering::Acquire);
                    #[cfg(windows)]
                    let mut fallback_reason: Option<&'static str> = None;
                    #[cfg(windows)]
                    if capture.method() == super::duplication::Method::GraphicsCapture {
                        let ever_delivered = delivered_once;
                        let alive = capture.is_source_alive();
                        let hidden = capture.is_source_hidden();
                        if ever_delivered || held_now || hidden || !alive {
                            wgc_silent.reset();
                        } else {
                            let elapsed = wgc_silent.advance(Instant::now());
                            if super::capture::should_fallback_from_wgc(
                                capture.method(),
                                ever_delivered,
                                elapsed,
                                alive,
                                hidden,
                                held_now,
                            ) {
                                fallback_reason = Some("wgc_no_frame_timeout");
                            }
                        }
                    }
                    #[cfg(windows)]
                    if let Some(reason) = fallback_reason {
                        ready.store(false, Ordering::Release);
                        if gpu_mode {
                            gpu_mode = false;
                            gpu_active.store(false, Ordering::Release);
                            capture.set_gpu_output(None);
                        }
                        encoder = None;
                        last_frame = None;
                        capture.stop_delivery();
                        handoff.drain(&frames);
                        capture.replace_with_fallback(
                            super::capture::StartParams {
                                source: settings.source,
                                cursor: settings.cursor,
                                fps: settings.fps,
                                policy,
                            },
                            reason,
                            &state.stop,
                            make_want(),
                            make_deliver(),
                            on_closed,
                        )?;
                        state.capture_method.store(
                            capture_method_to_u8(capture.method()),
                            Ordering::Release,
                        );
                        state
                            .hdr_capable
                            .store(capture.hdr_capable(), Ordering::Release);
                        state.keyframe.store(true, Ordering::Release);
                        stale_taken = 0;
                        last_fresh = Instant::now();
                        wgc_silent.reset();
                        black_watch.disarm();
                        black_probe = None;
                        ready.store(true, Ordering::Release);
                        continue;
                    }
                    if held_now {
                        last_fresh = Instant::now();
                    } else if let Some(step) =
                        recovery(last_fresh.elapsed(), stale_taken, last_frame.is_none())
                    {
                        tracing::debug!(
                            ?step,
                            captured = state.captured.load(Ordering::Relaxed),
                            encoded = state.encoded.load(Ordering::Relaxed),
                            "screen share source is stale"
                        );
                        if !capture.refresh(step) {
                            match capture.source_state(state.stop.load(Ordering::Acquire)) {
                                SourceState::Alive => {
                                    #[cfg(windows)]
                                    if capture.method()
                                        == super::duplication::Method::GraphicsCapture
                                        && !capture.is_source_hidden()
                                        && !delivered_once
                                    {
                                        ready.store(false, Ordering::Release);
                                        if gpu_mode {
                                            gpu_mode = false;
                                            gpu_active.store(false, Ordering::Release);
                                            capture.set_gpu_output(None);
                                        }
                                        encoder = None;
                                        last_frame = None;
                                        capture.stop_delivery();
                                        handoff.drain(&frames);
                                        capture.replace_with_fallback(
                                            super::capture::StartParams {
                                                source: settings.source,
                                                cursor: settings.cursor,
                                                fps: settings.fps,
                                                policy,
                                            },
                                            "wgc_refresh_failed",
                                            &state.stop,
                                            make_want(),
                                            make_deliver(),
                                            on_closed,
                                        )?;
                                        state.capture_method.store(
                                            capture_method_to_u8(capture.method()),
                                            Ordering::Release,
                                        );
                                        state
                                            .hdr_capable
                                            .store(capture.hdr_capable(), Ordering::Release);
                                        state.keyframe.store(true, Ordering::Release);
                                        stale_taken = 0;
                                        last_fresh = Instant::now();
                                        wgc_silent.reset();
                                        black_watch.disarm();
                                        black_probe = None;
                                        ready.store(true, Ordering::Release);
                                        continue;
                                    }
                                    return Err(Error::unavailable(
                                        "screen capture could not refresh a live source",
                                    ));
                                }
                                SourceState::Closing => {
                                    std::thread::sleep(CLOSED_CONFIRM_POLL);
                                    continue;
                                }
                                SourceState::Closed => {
                                    if !state.stop.load(Ordering::Acquire) {
                                        *state.error.lock().unwrap_or_else(|e| e.into_inner()) =
                                            Some("The shared window or display was closed".into());
                                        state.source_closed.store(true, Ordering::Release);
                                    }
                                    break;
                                }
                                SourceState::Failed => {
                                    tracing::warn!(
                                        source = source_kind(settings.source),
                                        captured = state.captured.load(Ordering::Relaxed),
                                        encoded = state.encoded.load(Ordering::Relaxed),
                                        "screen capture ended while the shared source still exists"
                                    );
                                    return Err(Error::unavailable(
                                        "Screen capture ended while the shared source still exists",
                                    ));
                                }
                            }
                        }
                        stale_taken += 1;
                    }
                }
                // A still desktop: repeat the last picture for a keyframe request or to keep the stream alive.
                let wanted = state.keyframe.load(Ordering::Acquire);
                let frame_interval = Duration::from_secs(1) / settings.fps.max(1);
                let due = if window.idle(last_fresh.elapsed(), frame_interval) {
                    true
                } else if wanted {
                    let since = *keyframe_wait.get_or_insert_with(Instant::now);
                    since.elapsed() >= KEYFRAME_WAIT
                } else if state.held.load(Ordering::Acquire) {
                    false
                } else {
                    last_encoded.elapsed() >= IDLE_REPEAT
                };
                if !due {
                    continue;
                }
                match last_frame.as_mut() {
                    Some(frame) => {
                        keyframe_wait = None;
                        Some(frame)
                    }
                    None => continue,
                }
            }
        };
        let Some(frame) = frame else { continue };
        window.encoding();
        let (frame_w, frame_h) = (frame.width, frame.height);

        let taken = state.preview_taken.load(Ordering::Acquire);
        let active = !initial_preview_sent
            || (taken != 0
                && micros(state.origin).saturating_sub(taken) < PREVIEW_ACTIVE.as_micros() as u64);
        let preview_due = active && last_preview.elapsed() >= PREVIEW_INTERVAL;
        if preview_due {
            last_preview = Instant::now();
        }

        let wanted_codec = u8_to_codec(state.requested_codec.load(Ordering::Acquire));
        if wanted_codec != active_codec {
            tracing::info!(
                from = active_codec.label(),
                to = wanted_codec.label(),
                "switching screen share encoder codec"
            );
            // Release the encoder session, but leave the capture input in
            // place until the replacement has negotiated its surface type.
            encoder = None;
            stats.keyframes = KeyframeWatch::default();
            active_codec = wanted_codec;
            state
                .active_codec
                .store(codec_to_u8(active_codec), Ordering::Release);
            state.keyframe.store(true, Ordering::Release);
        }

        if encoder.is_none() {
            // Opened at the rate asked for now, not the top: the first keyframe is sized for it.
            let bitrate = settings.clamp_bitrate(state.bitrate.load(Ordering::Acquire));
            #[cfg_attr(not(windows), allow(unused_mut))]
            let mut try_open = |codec: VideoCodec| -> Result<Encoder> {
                let cfg = Config {
                    codec,
                    ..base_config
                };
                #[cfg(windows)]
                if super::capture::gpu_encode_enabled()
                    && let Some(manager_raw) = capture.d3d11_manager_raw()
                    && let Ok(enc) = Encoder::new_with_d3d11_preset(
                        Config { bitrate, ..cfg },
                        gop_override,
                        capture.adapter_luid(),
                        capture.adapter_vendor(),
                        Some(manager_raw),
                        clips_preset,
                    )
                {
                    return Ok(enc);
                }
                open_encoder(&capture, cfg, bitrate, gop_override, clips_preset)
            };
            #[cfg_attr(not(windows), allow(unused_mut))]
            let mut opened = match try_open(active_codec) {
                Ok(enc) => enc,
                Err(error) if active_codec != VideoCodec::H264 => {
                    tracing::warn!(
                        codec = active_codec.label(),
                        "hardware encoder unavailable ({error}); falling back to H.264"
                    );
                    record_codec_failure(state, active_codec);
                    active_codec = VideoCodec::H264;
                    try_open(VideoCodec::H264)?
                }
                Err(error) => return Err(error),
            };
            #[cfg(windows)]
            {
                let previous = gpu_mode;
                gpu_mode = reopen_capture(previous, opened.uses_d3d11(), |direct| {
                    capture.set_gpu_output(direct.then_some((settings.width, settings.height)))
                });
                if !gpu_mode
                    && opened.uses_d3d11()
                    && let Err(error) = opened.disable_d3d11()
                {
                    if active_codec == VideoCodec::H264 {
                        return Err(error);
                    }
                    tracing::warn!(
                        codec = active_codec.label(),
                        "encoder CPU fallback failed ({error})"
                    );
                    record_codec_failure(state, active_codec);
                    active_codec = VideoCodec::H264;
                    continue;
                }
                if gpu_mode && !previous {
                    direct_since = Some(Instant::now());
                }
                gpu_active.store(gpu_mode, Ordering::Release);
                state.local_bt709.store(
                    gpu_mode && crate::picture::is_hd_bt709(settings.height),
                    Ordering::Release,
                );
                tracing::info!(
                    codec = active_codec.label(),
                    gpu_direct = gpu_mode,
                    reused_surface = previous && gpu_mode,
                    "screen share encoder reopened"
                );
            }
            encoder = Some(opened);
        }
        let Some(encoder_ref) = encoder.as_mut() else {
            continue;
        };
        if let Err(error) =
            encoder_ref.set_bitrate(settings.clamp_bitrate(state.bitrate.load(Ordering::Acquire)))
        {
            if active_codec != VideoCodec::H264 {
                tracing::warn!(
                    codec = active_codec.label(),
                    "hardware encoder bitrate update failed ({error}); falling back to H.264"
                );
                encoder = None;
                #[cfg(windows)]
                if gpu_mode {
                    gpu_mode = false;
                    gpu_active.store(false, Ordering::Release);
                    capture.set_gpu_output(None);
                }
                record_codec_failure(state, active_codec);
                active_codec = VideoCodec::H264;
                continue;
            }
            return Err(error);
        }
        #[cfg(windows)]
        if gpu_mode
            && encoder_ref.uses_d3d11()
            && superseded_cpu_frame(direct_since, captured_at, frame.gpu.is_some())
        {
            // Keep the pending keyframe request for the first new texture.
            continue;
        }
        #[cfg(windows)]
        if gpu_mode && (!encoder_ref.uses_d3d11() || frame.gpu.is_none()) {
            gpu_mode = false;
            gpu_active.store(false, Ordering::Release);
            capture.set_gpu_output(None);
            if let Err(error) = encoder_ref.disable_d3d11() {
                if active_codec != VideoCodec::H264 {
                    tracing::warn!(
                        codec = active_codec.label(),
                        "hardware encoder D3D11 fallback failed ({error}); falling back to H.264"
                    );
                    encoder = None;
                    record_codec_failure(state, active_codec);
                    active_codec = VideoCodec::H264;
                    continue;
                }
                return Err(error);
            }
        }

        let force = state.keyframe.swap(false, Ordering::AcqRel);
        if force {
            stats.keyframes.asked(Instant::now());
        }
        // An encoder that keeps ignoring keyframe requests (the viewers wait for one, and every picture until it is
        // dropped) is opened again, and after a second time handed to openh264 (or H.264 fallback for HEVC/AV1).
        if let Some(step) = stats.keyframes.overdue(Instant::now()) {
            tracing::warn!(
                ?step,
                codec = active_codec.label(),
                waited_ms = stats.keyframes.waited_ms(Instant::now()),
                backend = ?encoder_ref.backend(),
                "screen share encoder does not answer keyframe requests"
            );
            if step == KeyframeStep::Software && active_codec != VideoCodec::H264 {
                encoder = None;
                #[cfg(windows)]
                if gpu_mode {
                    gpu_mode = false;
                    gpu_active.store(false, Ordering::Release);
                    capture.set_gpu_output(None);
                }
                record_codec_failure(state, active_codec);
                active_codec = VideoCodec::H264;
                continue;
            }
            match encoder_ref.restart(step == KeyframeStep::Software) {
                Ok(()) => {
                    tracing::info!(
                        codec = active_codec.label(),
                        backend = ?encoder_ref.backend(),
                        "screen share encoder restarted"
                    )
                }
                Err(error) => {
                    tracing::warn!("screen share encoder restart failed: {error}");
                    if active_codec != VideoCodec::H264 {
                        encoder = None;
                        #[cfg(windows)]
                        if gpu_mode {
                            gpu_mode = false;
                            gpu_active.store(false, Ordering::Release);
                            capture.set_gpu_output(None);
                        }
                        record_codec_failure(state, active_codec);
                        active_codec = VideoCodec::H264;
                        continue;
                    }
                }
            }
            #[cfg(windows)]
            if gpu_mode && !encoder_ref.uses_d3d11() {
                gpu_mode = false;
                gpu_active.store(false, Ordering::Release);
                capture.set_gpu_output(None);
            }
        }

        let at = rising(captured_at.saturating_duration_since(state.origin), last_at);
        last_at = Some(at);

        let local_wanted = state.local_preview_enabled.load(Ordering::Acquire);
        let local = if local_wanted {
            state
                .local
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        } else {
            None
        };
        #[cfg(windows)]
        let mut encoded_on_gpu = false;
        #[cfg(windows)]
        let mut local_nv12_ready = false;
        let mut encode_fallback_to_h264 = false;
        #[cfg(windows)]
        let (convert_elapsed, encode_elapsed, output, local_chroma) = if gpu_mode
            && let Some(gpu) = frame.gpu.as_ref()
        {
            // Schedule non-blocking double-buffered NV12 readback BEFORE submitting to async NVENC so we never race
            // against the encoder or allocate/stall when own preview is unfocused, occluded, or hidden.
            if local.is_some() {
                local_nv12_ready = capture
                    .read_nv12_frame_async(gpu, &mut yuv)
                    .unwrap_or(false);
            } else {
                capture.clear_local_staging();
                if !yuv.is_empty() {
                    yuv = Vec::new();
                }
            }
            let encoding = Instant::now();
            let Some(encode_tex) = capture.prepare_encode_gpu(gpu) else {
                last_frame = None;
                state.keyframe.store(true, Ordering::Release);
                continue;
            };
            let encoded = encoder_ref.encode_d3d11_at(&encode_tex, force, at);
            capture.finish_encode_gpu(gpu);
            match encoded {
                Ok(output) => {
                    encoded_on_gpu = true;
                    (
                        Duration::ZERO,
                        encoding.elapsed(),
                        output,
                        Chroma::Interleaved,
                    )
                }
                Err(error) => {
                    tracing::warn!(
                        codec = active_codec.label(),
                        "disabling zero-copy GPU encode after failure ({error}); switching to CPU path"
                    );
                    gpu_mode = false;
                    gpu_active.store(false, Ordering::Release);
                    capture.set_gpu_output(None);
                    let disable_res = encoder_ref.disable_d3d11();
                    if let Err(err) = disable_res {
                        if active_codec != VideoCodec::H264 {
                            encode_fallback_to_h264 = true;
                            (Duration::ZERO, Duration::ZERO, None, Chroma::Interleaved)
                        } else {
                            return Err(err);
                        }
                    } else {
                        let converting = Instant::now();
                        if capture.read_nv12_frame(gpu, &mut yuv).is_err() {
                            last_frame = None;
                            state.keyframe.store(true, Ordering::Release);
                            continue;
                        }
                        let convert_elapsed = converting.elapsed();
                        let re_encoding = Instant::now();
                        match encoder_ref.encode_at(&yuv, Chroma::Interleaved, true, at) {
                            Ok(output) => (
                                convert_elapsed,
                                re_encoding.elapsed(),
                                output,
                                Chroma::Interleaved,
                            ),
                            Err(err) if active_codec != VideoCodec::H264 => {
                                tracing::warn!(
                                    codec = active_codec.label(),
                                    "hardware encoder failed on CPU path ({err}); falling back to H.264"
                                );
                                encode_fallback_to_h264 = true;
                                (
                                    convert_elapsed,
                                    re_encoding.elapsed(),
                                    None,
                                    Chroma::Interleaved,
                                )
                            }
                            Err(err) => return Err(err),
                        }
                    }
                }
            }
        } else if let Some(gpu) = frame.gpu.as_ref() {
            // In-flight GPU frame or idle repeat right after disabling GPU mode: read back NV12 directly.
            let converting = Instant::now();
            if capture.read_nv12_frame(gpu, &mut yuv).is_err() {
                last_frame = None;
                continue;
            }
            let convert_elapsed = converting.elapsed();
            let encoding = Instant::now();
            match encoder_ref.encode_at(&yuv, Chroma::Interleaved, force, at) {
                Ok(output) => (
                    convert_elapsed,
                    encoding.elapsed(),
                    output,
                    Chroma::Interleaved,
                ),
                Err(err) if active_codec != VideoCodec::H264 => {
                    tracing::warn!(
                        codec = active_codec.label(),
                        "hardware encoder failed ({err}); falling back to H.264"
                    );
                    encode_fallback_to_h264 = true;
                    (
                        convert_elapsed,
                        encoding.elapsed(),
                        None,
                        Chroma::Interleaved,
                    )
                }
                Err(err) => return Err(err),
            }
        } else {
            if yuv.len() != yuv_len {
                yuv.resize(yuv_len, 0);
            }
            let chroma = encoder_ref.chroma();
            let converting = Instant::now();
            to_yuv420_vec(
                &mut frame.data,
                SourceMeta {
                    width: frame_w as usize,
                    height: frame_h as usize,
                    stride: frame_w as usize * 4,
                    order: PixelOrder::Bgra,
                },
                settings.width as usize,
                settings.height as usize,
                chroma,
                &mut yuv,
            )?;
            let convert_elapsed = converting.elapsed();
            let encoding = Instant::now();
            match encoder_ref.encode_at(&yuv, chroma, force, at) {
                Ok(output) => (convert_elapsed, encoding.elapsed(), output, chroma),
                Err(err) if active_codec != VideoCodec::H264 => {
                    tracing::warn!(
                        codec = active_codec.label(),
                        "hardware encoder failed ({err}); falling back to H.264"
                    );
                    encode_fallback_to_h264 = true;
                    (convert_elapsed, encoding.elapsed(), None, chroma)
                }
                Err(err) => return Err(err),
            }
        };

        #[cfg(not(windows))]
        let (convert_elapsed, encode_elapsed, output, local_chroma) = {
            if yuv.len() != yuv_len {
                yuv.resize(yuv_len, 0);
            }
            let chroma = encoder_ref.chroma();
            let converting = Instant::now();
            to_yuv420_vec(
                &mut frame.data,
                SourceMeta {
                    width: frame_w as usize,
                    height: frame_h as usize,
                    stride: frame_w as usize * 4,
                    order: PixelOrder::Bgra,
                },
                settings.width as usize,
                settings.height as usize,
                chroma,
                &mut yuv,
            )?;
            let convert_elapsed = converting.elapsed();
            let encoding = Instant::now();
            match encoder_ref.encode_at(&yuv, chroma, force, at) {
                Ok(output) => (convert_elapsed, encoding.elapsed(), output, chroma),
                Err(err) if active_codec != VideoCodec::H264 => {
                    tracing::warn!(
                        codec = active_codec.label(),
                        "hardware encoder failed ({err}); falling back to H.264"
                    );
                    encode_fallback_to_h264 = true;
                    (convert_elapsed, encoding.elapsed(), None, chroma)
                }
                Err(err) => return Err(err),
            }
        };

        if encode_fallback_to_h264 {
            encoder = None;
            #[cfg(windows)]
            if gpu_mode {
                gpu_mode = false;
                gpu_active.store(false, Ordering::Release);
                capture.set_gpu_output(None);
            }
            record_codec_failure(state, active_codec);
            active_codec = VideoCodec::H264;
            continue;
        }

        stats.frame(
            convert_elapsed,
            encode_elapsed,
            output.as_ref().map_or(0, |output| output.data.len()),
        );
        state.backend.store(
            match encoder_ref.backend() {
                Backend::Hardware => 1,
                Backend::Software => 2,
            },
            Ordering::Release,
        );
        state
            .fell_back
            .store(encoder_ref.fell_back(), Ordering::Release);
        last_encoded = Instant::now();
        if let Some(output) = &output {
            stats.keyframes.output(output.keyframe, Instant::now());
        }
        let emitted_codec = encoder_ref.codec();
        match output {
            Some(output) => {
                if force && !output.keyframe && encoder_ref.backend() == Backend::Software {
                    // Synchronous software encoder did not honor it; ask again. Asynchronous HW
                    // encoders (`mf::Encoder`) may emit the preceding delta frame `N-1` while frame
                    // `N`'s forced IDR is still in flight—re-arming here triggers 2-3 back-to-back IDRs.
                    state.keyframe.store(true, Ordering::Release);
                }
                state.encoded.fetch_add(1, Ordering::AcqRel);
                publish(EncodedFrame {
                    data: output.data,
                    keyframe: output.keyframe,
                    timestamp: rtp_ticks(out_time(output.at, &mut last_out)),
                    codec: emitted_codec,
                });
            }
            None => {
                if force && encoder_ref.backend() == Backend::Software {
                    state.keyframe.store(true, Ordering::Release);
                }
            }
        }
        if let Err(error) = drain_pending_outputs(
            state,
            encoder_ref,
            &mut publish,
            &mut last_encoded,
            &mut stats,
            &mut last_out,
        ) {
            if active_codec != VideoCodec::H264 {
                tracing::warn!(
                    codec = active_codec.label(),
                    "hardware encoder drain failed ({error}); falling back to H.264"
                );
                encoder = None;
                #[cfg(windows)]
                if gpu_mode {
                    gpu_mode = false;
                    gpu_active.store(false, Ordering::Release);
                    capture.set_gpu_output(None);
                }
                record_codec_failure(state, active_codec);
                active_codec = VideoCodec::H264;
                continue;
            }
            return Err(error);
        }
        #[cfg(windows)]
        {
            capture.poll_encode_releases();
            if gpu_mode && !encoder_ref.uses_d3d11() {
                gpu_mode = false;
                gpu_active.store(false, Ordering::Release);
                capture.set_gpu_output(None);
            }
        }
        stats.report(
            (frame_w, frame_h),
            (settings.width, settings.height),
            encoder_ref.backend(),
            settings.clamp_bitrate(state.bitrate.load(Ordering::Acquire)),
            state.delivered.load(Ordering::Acquire),
        );

        if epoch != state.frame_epoch() {
            continue;
        }
        #[cfg(windows)]
        if encoded_on_gpu {
            state.local_bt709.store(
                crate::picture::is_hd_bt709(settings.height),
                Ordering::Release,
            );
            if local_nv12_ready && let Some(sink) = local {
                publish_local(&sink, settings.width, settings.height, local_chroma, &yuv);
                note_local_preview(
                    &mut trace,
                    LocalPreviewOutcome::Delivered,
                    settings.width,
                    settings.height,
                );
            } else if !local_wanted {
                note_local_preview(
                    &mut trace,
                    LocalPreviewOutcome::Disabled,
                    settings.width,
                    settings.height,
                );
            } else if local.is_none() {
                note_local_preview(
                    &mut trace,
                    LocalPreviewOutcome::NoConsumer,
                    settings.width,
                    settings.height,
                );
            }
        } else if let Some(sink) = local {
            state.local_bt709.store(false, Ordering::Release);
            publish_local(&sink, settings.width, settings.height, local_chroma, &yuv);
            note_local_preview(
                &mut trace,
                LocalPreviewOutcome::Delivered,
                settings.width,
                settings.height,
            );
        } else {
            note_local_preview(
                &mut trace,
                if local_wanted {
                    LocalPreviewOutcome::NoConsumer
                } else {
                    LocalPreviewOutcome::Disabled
                },
                settings.width,
                settings.height,
            );
        }
        #[cfg(not(windows))]
        if let Some(sink) = local {
            publish_local(&sink, settings.width, settings.height, local_chroma, &yuv);
            note_local_preview(
                &mut trace,
                LocalPreviewOutcome::Delivered,
                settings.width,
                settings.height,
            );
        } else {
            note_local_preview(
                &mut trace,
                if local_wanted {
                    LocalPreviewOutcome::NoConsumer
                } else {
                    LocalPreviewOutcome::Disabled
                },
                settings.width,
                settings.height,
            );
        }
        if preview_due {
            let mut produced_preview = false;
            #[cfg(windows)]
            if let Some(gpu) = frame.gpu.as_ref() {
                if let Some(downscaled) =
                    capture.read_gpu_preview(gpu, frame_w, frame_h, PREVIEW_WIDTH, PREVIEW_HEIGHT)
                {
                    *state.preview.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((epoch, downscaled));
                    produced_preview = true;
                }
            } else {
                let raw = Raw {
                    width: frame_w as usize,
                    height: frame_h as usize,
                    stride: frame_w as usize * 4,
                    order: PixelOrder::Bgra,
                    data: &frame.data,
                };
                if let Ok(downscaled) = downscale_rgba(raw, PREVIEW_WIDTH, PREVIEW_HEIGHT) {
                    *state.preview.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((epoch, downscaled));
                    produced_preview = true;
                }
            }
            #[cfg(not(windows))]
            {
                let raw = Raw {
                    width: frame_w as usize,
                    height: frame_h as usize,
                    stride: frame_w as usize * 4,
                    order: PixelOrder::Bgra,
                    data: &frame.data,
                };
                if let Ok(downscaled) = downscale_rgba(raw, PREVIEW_WIDTH, PREVIEW_HEIGHT) {
                    *state.preview.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((epoch, downscaled));
                    produced_preview = true;
                }
            }
            if produced_preview {
                initial_preview_sent = true;
            } else if !initial_preview_sent {
                initial_preview_attempts = initial_preview_attempts.saturating_add(1);
                if initial_preview_attempts >= 6 {
                    initial_preview_sent = true;
                }
            }
        }
    }
    // Always release the encoder and any pooled GPU frame before tearing down capture's D3D11 device & manager.
    tracing::debug!("screen capture releasing encoder");
    drop(encoder);
    drop(last_frame);
    tracing::debug!("screen capture closing device");
    drop(capture);
    tracing::debug!("screen capture device closed");
    if let Some(error) = state
        .error
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    {
        return Err(Error::unavailable(error));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn black_frame() -> Frame {
    Frame {
        width: 2,
        height: 2,
        data: [0, 0, 0, 255].repeat(4),
        at: Instant::now(),
        hdr: false,
    }
}

/// Five-second totals of the share's own work, written to the debug log: the sizes in and out, the encoder in use,
/// the rate asked for against the bytes the encoder gave back (outputs drained later are not counted), and the time
/// conversion and encoding take per frame. Quality questions start here: a share at its source size never scales,
/// and an encoded rate far under the target points at the encoder, a low target at the bandwidth estimate.
struct ShareStats {
    since: Instant,
    frames: u32,
    bytes: usize,
    convert: Duration,
    encode: Duration,
    /// Source pictures on the share's grid at the last report (`State::delivered`).
    delivered: u64,
    /// Kept across reports.
    keyframes: KeyframeWatch,
}

/// A keyframe asked of the encoder that has not come after this long, while this many pictures went through it, is
/// overdue: an encoder answers within a picture or two. Our own rule.
const KEYFRAME_OVERDUE: Duration = Duration::from_millis(1500);
const KEYFRAME_OVERDUE_PICTURES: u32 = 10;
/// A second overdue keyframe this soon after a restart hands the stream to openh264.
const KEYFRAME_RESTART_GRACE: Duration = Duration::from_secs(60);

/// What to do about an encoder that does not answer keyframe requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyframeStep {
    Reopen,
    Software,
}

/// Keyframes asked of the encoder and given back, and whether one is overdue.
#[derive(Default)]
struct KeyframeWatch {
    asked: Option<Instant>,
    pictures: u32,
    restarted: Option<Instant>,
    requested: u64,
    produced: u64,
    restarts: u64,
    last_keyframe: Option<Instant>,
    /// Counts at the last report.
    reported: (u64, u64),
}

impl KeyframeWatch {
    fn asked(&mut self, now: Instant) {
        self.requested += 1;
        if self.asked.is_none() {
            self.asked = Some(now);
            self.pictures = 0;
        }
    }

    fn output(&mut self, keyframe: bool, now: Instant) {
        if keyframe {
            self.produced += 1;
            self.last_keyframe = Some(now);
            self.asked = None;
        } else if self.asked.is_some() {
            self.pictures += 1;
        }
    }

    fn waited_ms(&self, now: Instant) -> u64 {
        self.asked
            .map_or(0, |at| now.saturating_duration_since(at).as_millis() as u64)
    }

    /// The step to take now when a requested keyframe is overdue; the wait then starts again.
    fn overdue(&mut self, now: Instant) -> Option<KeyframeStep> {
        let asked = self.asked?;
        if now.saturating_duration_since(asked) < KEYFRAME_OVERDUE
            || self.pictures < KEYFRAME_OVERDUE_PICTURES
        {
            return None;
        }
        let step = if self
            .restarted
            .is_some_and(|at| now.saturating_duration_since(at) < KEYFRAME_RESTART_GRACE)
        {
            KeyframeStep::Software
        } else {
            KeyframeStep::Reopen
        };
        self.restarted = Some(now);
        self.restarts += 1;
        self.asked = Some(now);
        self.pictures = 0;
        Some(step)
    }
}

impl ShareStats {
    const EVERY: Duration = Duration::from_secs(5);

    fn new() -> Self {
        Self {
            since: Instant::now(),
            frames: 0,
            bytes: 0,
            convert: Duration::ZERO,
            encode: Duration::ZERO,
            delivered: 0,
            keyframes: KeyframeWatch::default(),
        }
    }

    fn frame(&mut self, convert: Duration, encode: Duration, bytes: usize) {
        self.frames += 1;
        self.bytes += bytes;
        self.convert += convert;
        self.encode += encode;
    }

    /// An output that came out after its own picture's encode call: its bytes count, it is not another picture.
    fn drained(&mut self, bytes: usize, keyframe: bool, now: Instant) {
        self.bytes += bytes;
        self.keyframes.output(keyframe, now);
    }

    fn report(
        &mut self,
        source: (u32, u32),
        sent: (u32, u32),
        backend: Backend,
        target: u32,
        delivered: u64,
    ) {
        let elapsed = self.since.elapsed();
        if elapsed < Self::EVERY || self.frames == 0 {
            return;
        }
        let seconds = elapsed.as_secs_f64();
        let per_frame = |total: Duration| total.as_secs_f64() * 1000. / f64::from(self.frames);
        let now = Instant::now();
        let watch = &mut self.keyframes;
        let (requested, produced) = (
            watch.requested - watch.reported.0,
            watch.produced - watch.reported.1,
        );
        watch.reported = (watch.requested, watch.produced);
        tracing::debug!(
            keyframes_requested = requested,
            keyframes_encoded = produced,
            since_keyframe_ms = watch
                .last_keyframe
                .map(|at| now.saturating_duration_since(at).as_millis() as u64),
            keyframe_waited_ms = watch.waited_ms(now),
            encoder_restarts = watch.restarts,
            "screen share keyframes"
        );
        tracing::debug!(
            source = %format!("{}x{}", source.0, source.1),
            sent = %format!("{}x{}", sent.0, sent.1),
            backend = ?backend,
            fps = %format!("{:.1}", f64::from(self.frames) / seconds),
            source_fps = %format!(
                "{:.1}",
                delivered.saturating_sub(self.delivered) as f64 / seconds
            ),
            target_kbps = target / 1000,
            encoded_kbps = (self.bytes as f64 * 8. / seconds / 1000.) as u64,
            convert_ms = %format!("{:.2}", per_frame(self.convert)),
            encode_ms = %format!("{:.2}", per_frame(self.encode)),
            "screen share"
        );
        let keyframes = std::mem::take(&mut self.keyframes);
        *self = Self::new();
        self.keyframes = keyframes;
        self.delivered = delivered;
    }
}

/// One picture of `source`, for the picker: a single capture frame cut down to fit `max_width` x `max_height`.
#[cfg(windows)]
pub(super) fn thumbnail(
    source: super::SourceId,
    max_width: u32,
    max_height: u32,
) -> Result<Picture> {
    thumbnail_with_policy(
        source,
        max_width,
        max_height,
        super::capture::CapturePolicy::from_env(),
    )
}

#[cfg(windows)]
pub(super) fn thumbnail_with_policy(
    source: super::SourceId,
    max_width: u32,
    max_height: u32,
    policy: super::capture::CapturePolicy,
) -> Result<Picture> {
    use super::capture;
    use super::gdi;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::HMONITOR;

    const WGC_THUMBNAIL_TIMEOUT: Duration = Duration::from_millis(500);

    match source {
        super::SourceId::Window(hwnd_raw) => {
            if super::enumerate::is_window_minimized_or_cloaked(hwnd_raw) {
                return super::last_look::recall(hwnd_raw, max_width, max_height)
                    .ok_or_else(|| Error::unavailable("minimized window has no live preview"));
            }
            let hwnd = HWND(hwnd_raw as usize as _);
            let expected_identity = gdi::window_identity(hwnd)
                .ok_or_else(|| Error::unavailable("Selected window is no longer available"))?;
            if !gdi::window_display_affinity_allowed(hwnd) {
                return Err(Error::unavailable("window does not allow screen capture"));
            }

            let verify_identity = || -> Result<()> {
                if gdi::window_matches_identity(gdi::window_identity(hwnd), expected_identity) {
                    Ok(())
                } else {
                    Err(Error::unavailable("Selected window was closed or replaced"))
                }
            };

            let mut black_fallback: Option<(Vec<u8>, u32, u32)> = None;
            let mut gdi_reason = "gdi_disabled";

            if !policy.fail_gdi {
                match gdi::print_window_once(hwnd, gdi::PRINT_WINDOW_THUMBNAIL_TIMEOUT) {
                    Ok((bgra, w, h)) => {
                        verify_identity()?;
                        if !gdi::is_all_black_bgra(&bgra, w, h) {
                            return thumbnail_from(&bgra, w, h, max_width, max_height);
                        }
                        // Preserve legitimate GDI black frames (classic GDI leaves alpha 0) in case no other method
                        // produces a non-black picture, while still trying BitBlt/DXGI/WGC first.
                        black_fallback = Some((bgra, w, h));
                        let mut dib = None;
                        if let Ok((blt, bw, bh)) = gdi::capture_window_bitblt(hwnd, false, &mut dib)
                            && !gdi::is_all_black_bgra(&blt, bw, bh)
                        {
                            verify_identity()?;
                            return thumbnail_from(&blt, bw, bh, max_width, max_height);
                        }
                        gdi_reason = "printwindow_black";
                    }
                    Err(gdi::PrintWindowError::DisplayAffinity) => {
                        return Err(Error::unavailable("window does not allow screen capture"));
                    }
                    Err(_) => {
                        let mut dib = None;
                        if let Ok((bgra, w, h)) = gdi::capture_window_bitblt(hwnd, false, &mut dib)
                        {
                            verify_identity()?;
                            if !gdi::is_all_black_bgra(&bgra, w, h) {
                                return thumbnail_from(&bgra, w, h, max_width, max_height);
                            }
                            black_fallback = Some((bgra, w, h));
                        }
                        gdi_reason = "printwindow_failed";
                    }
                }
            }

            let mut saw_access_denied = false;
            match capture::capture_wgc_once(source, WGC_THUMBNAIL_TIMEOUT, policy) {
                Ok((bgra, w, h)) => {
                    verify_identity()?;
                    tracing::info!(
                        method = "graphics_capture",
                        source = "window",
                        reason = gdi_reason,
                        "captured picker thumbnail via fallback"
                    );
                    return thumbnail_from(&bgra, w, h, max_width, max_height);
                }
                Err(Error::WindowsCaptureDenied) => saw_access_denied = true,
                Err(_) => {}
            }

            if let Some((bgra, w, h)) = black_fallback {
                verify_identity()?;
                return thumbnail_from(&bgra, w, h, max_width, max_height);
            }
            if saw_access_denied {
                Err(Error::WindowsCaptureDenied)
            } else {
                Err(Error::unavailable("the source produced no picture"))
            }
        }
        super::SourceId::Display(monitor_raw) => {
            let monitor = HMONITOR(monitor_raw as usize as _);
            if !policy.fail_gdi {
                let mut dib = None;
                if let Ok((bgra, w, h)) = gdi::capture_display_bitblt(monitor, false, &mut dib) {
                    return thumbnail_from(&bgra, w, h, max_width, max_height);
                }
            }
            if !policy.fail_duplication
                && let Ok((bgra, w, h)) = capture::capture_display_duplication_once(monitor)
            {
                tracing::info!(
                    method = "duplication",
                    source = "display",
                    reason = "gdi_failed",
                    "captured picker thumbnail via fallback"
                );
                return thumbnail_from(&bgra, w, h, max_width, max_height);
            }
            match capture::capture_wgc_once(source, WGC_THUMBNAIL_TIMEOUT, policy) {
                Ok((bgra, w, h)) => {
                    tracing::info!(
                        method = "graphics_capture",
                        source = "display",
                        reason = "gdi_and_dxgi_failed",
                        "captured picker thumbnail via fallback"
                    );
                    thumbnail_from(&bgra, w, h, max_width, max_height)
                }
                Err(Error::WindowsCaptureDenied) => Err(Error::WindowsCaptureDenied),
                Err(_) => Err(Error::unavailable("the source produced no picture")),
            }
        }
    }
}

/// One picture of `source`, for the picker: a single capture frame cut down to fit `max_width` x `max_height`.
#[cfg(target_os = "linux")]
pub(super) fn thumbnail(
    source: super::SourceId,
    max_width: u32,
    max_height: u32,
) -> Result<Picture> {
    let (send, receive) = mpsc::sync_channel::<Frame>(1);
    let cancel = AtomicBool::new(false);
    let captured = Arc::new(AtomicBool::new(false));
    let want_flag = Arc::clone(&captured);
    let capture = Capture::start(
        source,
        false,
        30,
        &cancel,
        move || !want_flag.load(Ordering::Acquire),
        move |frame| {
            if !captured.swap(true, Ordering::AcqRel) {
                let _ = send.try_send(frame);
            }
        },
        || {},
    )?;
    let frame = receive
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| Error::unavailable("the source produced no picture"))?;
    drop(capture);
    thumbnail_from(
        &frame.data,
        frame.width,
        frame.height,
        max_width,
        max_height,
    )
}

/// Outcome of attempting to hand a worker frame to the owner's local preview tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalPreviewOutcome {
    Delivered,
    NoConsumer,
    Disabled,
}

/// One-shot diagnostic latches for a single [`Worker`] run.
#[derive(Default)]
struct WorkerTrace {
    first_frame: bool,
    local_delivered: bool,
    local_no_consumer: bool,
    local_disabled: bool,
}

impl WorkerTrace {
    fn record_first_frame(&mut self) -> bool {
        !std::mem::replace(&mut self.first_frame, true)
    }

    fn record_local(&mut self, outcome: LocalPreviewOutcome) -> bool {
        let slot = match outcome {
            LocalPreviewOutcome::Delivered => &mut self.local_delivered,
            LocalPreviewOutcome::NoConsumer => &mut self.local_no_consumer,
            LocalPreviewOutcome::Disabled => &mut self.local_disabled,
        };
        !std::mem::replace(slot, true)
    }
}

fn note_local_preview(
    trace: &mut WorkerTrace,
    outcome: LocalPreviewOutcome,
    width: u32,
    height: u32,
) {
    if !trace.record_local(outcome) {
        return;
    }
    match outcome {
        LocalPreviewOutcome::Delivered => {
            tracing::info!(width, height, "screen share first local preview delivered");
        }
        LocalPreviewOutcome::NoConsumer => {
            tracing::debug!("screen share local preview skipped: no consumer");
        }
        LocalPreviewOutcome::Disabled => {
            tracing::debug!("screen share local preview skipped: disabled");
        }
    }
}

fn publish_local(sink: &LocalSink, width: u32, height: u32, chroma: Chroma, planes: &[u8]) {
    sink(Picture::from_bytes(
        width,
        height,
        match chroma {
            Chroma::Interleaved => Layout::Nv12,
            Chroma::Planar => Layout::I420,
        },
        planes.to_vec(),
    ));
}

/// Pictures from the capture thread to the encoder. The channel holds one; a picture that arrives while it is full
/// waits here in place of any older one, so the encoder takes the newest. Screen capture only delivers changes: a
/// change skipped because the encoder was busy would otherwise leave viewers with the picture before it for as long
/// as the screen stays still.
struct Handoff<T> {
    newest: Mutex<Option<T>>,
    /// Set before queuing a frame into `channel`/`newest` and cleared once `worker::run` consumes it,
    /// so GPU-direct `want()` skips extra `VideoProcessorBlt` + `Flush()` work while a fresh frame waits.
    pending: AtomicBool,
}

impl<T> Default for Handoff<T> {
    fn default() -> Self {
        Self {
            newest: Mutex::new(None),
            pending: AtomicBool::new(false),
        }
    }
}

impl<T> Handoff<T> {
    fn has_pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    fn deliver(&self, frame: T, channel: &mpsc::SyncSender<T>) {
        // Publish `pending = true` before `try_send` so a concurrent consumer cannot clear it
        // first and leave `pending` stuck `true` on an empty queue.
        self.pending.store(true, Ordering::Release);
        match channel.try_send(frame) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(frame)) => {
                *self.newest.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame);
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                self.pending.store(false, Ordering::Release);
            }
        }
    }

    fn take(
        &self,
        channel: &mpsc::Receiver<T>,
        timeout: Duration,
    ) -> std::result::Result<Option<T>, mpsc::RecvTimeoutError> {
        match channel.recv_timeout(timeout) {
            Ok(frame) => {
                let latest = self.newer().unwrap_or(frame);
                self.pending.store(false, Ordering::Release);
                Ok(Some(latest))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let latest = self.newer();
                self.pending.store(false, Ordering::Release);
                Ok(latest)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.pending.store(false, Ordering::Release);
                Err(mpsc::RecvTimeoutError::Disconnected)
            }
        }
    }

    /// The picture that came while the channel was full, if any.
    fn newer(&self) -> Option<T> {
        self.newest.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Drops every buffered frame from both `channel` and `newest`, used before tearing down a replaced D3D11 device.
    #[cfg(any(windows, test))]
    fn drain(&self, channel: &mpsc::Receiver<T>) {
        while channel.try_recv().is_ok() {}
        let _ = self.newer();
        self.pending.store(false, Ordering::Release);
    }
}

/// The sender's congestion window drops one fresh picture in `every`, as libwebrtc's `VideoStreamEncoder::OnFrame` does
/// with `cwnd_frame_counter_++ % cwnd_frame_drop_interval_ == 0`. A dropped picture is still read back and kept as the
/// last one: a capturer that only delivers changes sends nothing more on a still screen, so the change that was
/// dropped goes out once two picture intervals pass without a newer one.
#[derive(Default)]
struct WindowDrop {
    counter: u32,
    unsent: bool,
}

impl WindowDrop {
    /// Whether a fresh picture is encoded under a window that drops one in `every` (0 drops none).
    fn fresh(&mut self, every: u32) -> bool {
        let dropped = every != 0 && self.counter.is_multiple_of(every);
        self.counter = self.counter.wrapping_add(1);
        self.unsent = dropped;
        !dropped
    }

    /// Whether the last picture, dropped by the window `since_fresh` ago, is due: no newer one came in two picture
    /// intervals, so the source has gone still.
    fn idle(&self, since_fresh: Duration, frame_interval: Duration) -> bool {
        self.unsent && since_fresh >= frame_interval * 2
    }

    fn encoding(&mut self) {
        self.unsent = false;
    }
}

#[cfg(test)]
mod tests {
    /// A capture thread stuck closing its session (an unanswered `StopCapture`) no longer holds the caller: stopping
    /// gives up after the limit and leaves it running. One that stops in time is joined.
    #[test]
    fn an_abandoned_open_does_not_ask_the_os_for_video_or_audio() {
        use crate::screen::{Resolution, Source, SourceId};
        let source = Source {
            id: SourceId::Window(u64::MAX),
            name: "Cancelled test".into(),
            width: 1280,
            height: 720,
            refresh_hz: 60,
            icon: None,
        };
        let settings = Settings::new(&source, Resolution::P720, 30, true, true).unwrap();
        let cancel = Arc::new(AtomicBool::new(true));
        let result = Worker::start_until(
            settings,
            settings.bitrate,
            cancel,
            |_| panic!("video after cancellation"),
            |_| panic!("sound after cancellation"),
        );
        let Some(error) = result.err() else {
            panic!("unexpected capture")
        };
        assert!(error.to_string().contains("cancelled"), "{error}");
    }

    #[test]
    fn stopping_waits_a_bounded_time_for_the_capture_thread() {
        let (release, stuck) = mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let _ = stuck.recv();
        });
        let started = Instant::now();
        assert!(!join_within(thread, Duration::from_millis(100)));
        let waited = started.elapsed();
        assert!(
            waited >= Duration::from_millis(100) && waited < Duration::from_secs(2),
            "{waited:?}"
        );
        let _ = release.send(());

        let quick = std::thread::spawn(|| std::thread::sleep(Duration::from_millis(10)));
        assert!(join_within(quick, Duration::from_secs(2)));

        let failed = std::thread::spawn(|| panic!("capture teardown failed"));
        assert!(!join_within(failed, Duration::from_secs(2)));
    }

    #[test]
    fn a_picture_that_comes_while_the_encoder_is_busy_replaces_the_waiting_one() {
        let (send, receive) = mpsc::sync_channel::<u32>(1);
        let handoff = Handoff::default();
        handoff.deliver(1, &send);
        // The encoder is busy: the channel is full, and later changes wait, the newest last.
        handoff.deliver(2, &send);
        handoff.deliver(3, &send);
        let taken = receive
            .try_recv()
            .ok()
            .map(|older| handoff.newer().unwrap_or(older));
        assert_eq!(
            taken,
            Some(3),
            "the newest change is encoded, not the first"
        );
        assert_eq!(handoff.newer(), None);
        assert!(receive.try_recv().is_err());
        // A change that lands in the slot just after the encoder took the channel's is found on its next wait.
        handoff.deliver(4, &send);
        handoff.deliver(5, &send);
        assert_eq!(receive.try_recv().ok(), Some(4));
        assert_eq!(handoff.newer(), Some(5));
    }

    #[test]
    fn a_change_dropped_by_the_congestion_window_goes_out_once_the_screen_is_still() {
        let interval = Duration::from_millis(16);
        let mut window = WindowDrop::default();
        // One in two: the first, third and fifth pictures are dropped, as libwebrtc counts.
        let encoded: Vec<bool> = (0..6).map(|_| window.fresh(2)).collect();
        assert_eq!(encoded, [false, true, false, true, false, true]);
        assert!(
            !window.idle(Duration::from_secs(10), interval),
            "the last one was sent"
        );
        // The last change before a still screen is dropped: it waits while newer pictures may still come, then goes.
        assert!(!window.fresh(2));
        assert!(!window.idle(interval, interval));
        assert!(window.idle(interval * 2, interval));
        window.encoding();
        assert!(!window.idle(Duration::from_secs(10), interval), "sent once");
        // No window drops nothing.
        let mut window = WindowDrop::default();
        assert!((0..100).all(|_| window.fresh(0)));
        assert!(!window.idle(Duration::from_secs(10), interval));
    }

    use super::*;
    use crate::screen::{AudioMode, AudioSelection};

    #[cfg(target_os = "macos")]
    #[test]
    fn concealment_discards_queued_pixels_and_keeps_the_first_resumed_frame() {
        let frames = ScreenFrames::default();
        let mut old = black_frame();
        old.data[0] = 12;
        frames.show(old);
        assert!(!frames.wants_frame(false, || true));
        frames.conceal();
        frames.conceal();
        assert!(frames.wants_frame(true, || panic!("resume should bypass pacing")));
        assert!(matches!(
            frames.receive(0, Duration::ZERO),
            ScreenInput::Concealed(1)
        ));
        assert!(matches!(
            frames.receive(1, Duration::ZERO),
            ScreenInput::Idle
        ));

        let mut resumed = black_frame();
        resumed.data[0] = 34;
        frames.show(resumed);
        frames.conceal();
        let mut resumed = black_frame();
        resumed.data[0] = 56;
        frames.show(resumed);
        assert!(matches!(
            frames.receive(1, Duration::ZERO),
            ScreenInput::Concealed(2)
        ));
        match frames.receive(2, Duration::ZERO) {
            ScreenInput::Frame(frame) => assert_eq!(frame.data[0], 56),
            _ => panic!("the resumed frame was lost"),
        }
        assert!(!frames.wants_frame(true, || true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn concealed_picture_encodes_to_a_black_keyframe() {
        let mut frame = black_frame();
        let (width, height) = (64, 36);
        let luma = width * height;
        let mut planes = vec![0; luma * 3 / 2];
        to_yuv420_vec(
            &mut frame.data,
            SourceMeta {
                width: 2,
                height: 2,
                stride: 8,
                order: PixelOrder::Bgra,
            },
            width,
            height,
            Chroma::Planar,
            &mut planes,
        )
        .unwrap();
        assert!(planes[..luma].iter().all(|&y| y == 16));
        assert!(planes[luma..].iter().all(|&uv| uv == 128));
        let mut encoder = Encoder::software(Config {
            codec: VideoCodec::H264,
            width: width as u32,
            height: height as u32,
            fps: 30,
            bitrate: 500_000,
            max_bytes: h264::MAX_ACCESS_UNIT,
            profile: Profile::Main,
            content: Content::Screen,
        })
        .unwrap();
        let encoded = encoder
            .encode(&planes, Chroma::Planar, true)
            .unwrap()
            .unwrap();
        assert!(encoded.keyframe);
        let mut decoder = crate::decode::Decoder::software().unwrap();
        let picture = decoder.decode(&encoded.data).unwrap().unwrap();
        let rgba = picture.to_rgba().unwrap();
        assert!(
            rgba.chunks_exact(4).all(|pixel| {
                pixel[..3].iter().all(|&channel| channel <= 24) && pixel[3] == 255
            })
        );
    }

    #[test]
    fn an_ignored_keyframe_request_reopens_the_encoder_then_falls_back() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut watch = KeyframeWatch::default();
        watch.asked(at(0));
        for n in 0..9 {
            watch.output(false, at(100 + n * 16));
        }
        assert_eq!(
            watch.overdue(at(2_000)),
            None,
            "too few pictures went through"
        );
        watch.output(false, at(2_000));
        assert_eq!(watch.overdue(at(1_400)), None, "not yet overdue");
        assert_eq!(watch.overdue(at(2_000)), Some(KeyframeStep::Reopen));
        for n in 0..10 {
            watch.output(false, at(2_100 + n * 16));
        }
        assert_eq!(
            watch.overdue(at(3_600)),
            Some(KeyframeStep::Software),
            "ignored again soon after"
        );
        watch.output(true, at(3_700));
        assert_eq!(watch.overdue(at(9_000)), None, "answered");
        assert_eq!((watch.requested, watch.produced, watch.restarts), (1, 1, 2));
        // Much later another ignored request reopens first again.
        watch.asked(at(100_000));
        for n in 0..10 {
            watch.output(false, at(100_000 + n * 16));
        }
        assert_eq!(watch.overdue(at(101_500)), Some(KeyframeStep::Reopen));
    }

    #[test]
    fn local_stream_keeps_full_size_planes_and_every_admitted_frame() {
        for (chroma, layout) in [
            (Chroma::Interleaved, Layout::Nv12),
            (Chroma::Planar, Layout::I420),
        ] {
            let (width, height) = (1920, 1080);
            let mut planes = vec![128; layout.len(width, height).unwrap()];
            let received = Arc::new(Mutex::new(Vec::new()));
            let seen = received.clone();
            let sink: LocalSink = Arc::new(move |picture| {
                assert_eq!(
                    (picture.width, picture.height, picture.layout),
                    (width, height, layout)
                );
                let data = picture.materialize().unwrap();
                assert_eq!(data.len(), layout.len(width, height).unwrap());
                assert!(data[1..].iter().all(|&value| value == 128));
                seen.lock().unwrap().push(data[0]);
            });
            let cadence = Cadence::new(60);
            for frame in 0..60 {
                assert!(cadence.admit(1 + u64::from(frame) * 16_667));
                planes[0] = frame;
                publish_local(&sink, width, height, chroma, &planes);
            }
            assert_eq!(*received.lock().unwrap(), (0..60).collect::<Vec<u8>>());
        }
    }

    /// Frames of a `hz` display for one second, through the gate of a `fps` share: how many are taken and the longest
    /// gap between two taken ones, in microseconds.
    fn through(hz: u64, fps: u32) -> (usize, u64) {
        let cadence = Cadence::new(fps);
        let taken: Vec<u64> = (1..=hz)
            .map(|frame| frame * 1_000_000 / hz)
            .filter(|&at| cadence.admit(at))
            .collect();
        let gap = taken.windows(2).map(|w| w[1] - w[0]).max().unwrap_or(0);
        (taken.len(), gap)
    }

    /// The gate as it was: an interval (less a tenth) after the last taken frame.
    fn through_old(hz: u64, fps: u64) -> usize {
        let interval = 1_000_000 / fps;
        let mut last = 0u64;
        (1..=hz)
            .map(|frame| frame * 1_000_000 / hz)
            .filter(|&at| {
                let take = last == 0 || at - last >= interval * 9 / 10;
                if take {
                    last = at;
                }
                take
            })
            .count()
    }

    #[test]
    #[cfg(any(windows, target_os = "linux"))]
    fn soundshare_follows_the_shared_window_s_process() {
        assert_eq!(soundshare_target(Some(4242), 100), Some(4242));
        // A display share, a window without a known process, or one of ours: the whole machine minus this process.
        assert_eq!(soundshare_target(None, 100), None);
        assert_eq!(soundshare_target(Some(0), 100), None);
        assert_eq!(soundshare_target(Some(1), 100), None);
        assert_eq!(soundshare_target(Some(100), 100), None);
    }

    /// The process a share hears: none for a display (the whole machine then), a window's own, and for a window without
    /// a process no sound at all rather than the whole machine (the native 0 is no soundshare id).
    #[cfg(windows)]
    #[test]
    fn a_window_share_hears_the_window_s_process_or_nothing() {
        assert_eq!(source_process(super::super::SourceId::Display(0)), None);
        let window = super::super::soundshare::hidden_window();
        assert_eq!(
            source_process(super::super::SourceId::Window(window)),
            Some(std::process::id())
        );
        // A handle no window has.
        let gone = super::super::SourceId::Window(0);
        assert_eq!(source_process(gone), None);
        let started = start_audio(gone, |_| panic!("no sound is captured"));
        assert!(started.capture.is_none() && started.pump.is_none() && !started.failed);
    }

    #[test]
    fn only_a_share_that_excludes_gravecord_has_its_media_mixed_in() {
        let system = AudioSelection::default();
        let own = "gravecord";
        // A display, or one of gravecord's own windows: the loopback leaves gravecord out, its media is added.
        for window_pid in [None, Some(100)] {
            assert!(carries_app_audio(
                soundshare_target(window_pid, 100),
                &system,
                own
            ));
        }
        // Another application's window: only its own sound.
        assert!(!carries_app_audio(
            soundshare_target(Some(4242), 100),
            &system,
            own
        ));
        let only_firefox = AudioSelection {
            mode: AudioMode::Only,
            apps: vec!["firefox".into()],
        };
        let without_gravecord = AudioSelection {
            mode: AudioMode::System,
            apps: vec![own.into()],
        };
        // On Linux the application choice decides; elsewhere the system cannot tell applications apart.
        let expected = !cfg!(target_os = "linux");
        assert_eq!(carries_app_audio(None, &only_firefox, own), expected);
        assert_eq!(carries_app_audio(None, &without_gravecord, own), expected);
        assert!(!own_binary().is_empty());
    }

    #[test]
    fn a_codec_change_keeps_the_live_nv12_capture_and_its_pending_picture() {
        // A callback can run between dropping H.264 and opening HEVC. It
        // must not see CPU staging when both encoders accept NV12.
        let mut changes = Vec::new();
        assert!(super::reopen_capture(true, true, |direct| {
            changes.push(direct);
            true
        }));
        assert!(changes.is_empty());
        assert!(!super::reopen_capture(true, false, |direct| {
            changes.push(direct);
            true
        }));
        assert!(super::reopen_capture(false, true, |direct| {
            changes.push(direct);
            true
        }));
        assert_eq!(changes, [false, true]);
        assert!(!super::reopen_capture(false, true, |_| false));
        assert!(!super::reopen_capture(false, false, |_| unreachable!()));
    }

    #[test]
    fn only_in_flight_bgra_frames_are_skipped_when_gpu_capture_starts() {
        let old = Instant::now();
        let direct = old + Duration::from_millis(50);
        assert!(super::superseded_cpu_frame(Some(direct), old, false));
        assert!(!super::superseded_cpu_frame(Some(direct), old, true));
        assert!(!super::superseded_cpu_frame(Some(direct), direct, false));
        assert!(!super::superseded_cpu_frame(None, old, false));
        let repeat = direct + super::KEYFRAME_WAIT;
        assert!(!super::superseded_cpu_frame(Some(direct), repeat, false));
    }

    #[test]
    fn encode_times_are_the_capture_times_and_never_go_back() {
        let ms = Duration::from_millis;
        assert_eq!(rising(ms(10), None), ms(10));
        // A gap in capture stays a gap: the timestamp follows the picture, not a frame counter.
        assert_eq!(rising(ms(250), Some(ms(10))), ms(250));
        // An equal or older reading is moved just past the previous one.
        assert_eq!(
            rising(ms(250), Some(ms(250))),
            ms(250) + Duration::from_micros(1)
        );
        assert_eq!(
            rising(ms(5), Some(ms(250))),
            ms(250) + Duration::from_micros(1)
        );
        // Outputs keep their picture's time and rise strictly whatever order an encoder gives them in.
        let mut last = None;
        assert_eq!(out_time(ms(10), &mut last), ms(10));
        assert_eq!(out_time(ms(43), &mut last), ms(43));
        assert_eq!(
            out_time(ms(30), &mut last),
            ms(43) + Duration::from_micros(1)
        );
    }

    #[test]
    fn cadence_keeps_the_rate_of_faster_sources() {
        for hz in [60, 144, 165] {
            println!(
                "{hz} Hz display at 60 fps: {} fps before, {} fps now",
                through_old(hz, 60),
                through(hz, 60).0
            );
        }
        assert_eq!(through_old(144, 60), 48);
        // A faster monitor shared at 60 fps gives 60 pictures a second, never further apart than one interval plus
        // one refresh (21 ms from 144 Hz).
        for hz in [60, 75, 120, 144, 165, 240] {
            let (count, gap) = through(hz, 60);
            assert!((59..=61).contains(&count), "{hz} Hz gave {count} fps");
            assert!(
                gap <= 16_667 + 1_000_000 / hz + 1,
                "{hz} Hz: gap of {gap} us"
            );
        }
        assert!((29..=31).contains(&through(144, 30).0));
        // A slower source gives what it has, one picture per refresh.
        assert_eq!(through(30, 60).0, 30);
        // A source on the grid but jittering a little early keeps every frame.
        let cadence = Cadence::new(60);
        let taken = (1..=60u64)
            .map(|frame| frame * 16_667 - if frame % 2 == 0 { 1_000 } else { 0 })
            .filter(|&at| cadence.admit(at))
            .count();
        assert_eq!(taken, 60);
        // After a still desktop the grid restarts instead of bursting.
        let cadence = Cadence::new(60);
        assert!(cadence.admit(1));
        assert!(cadence.admit(5_000_000));
        assert!(!cadence.admit(5_006_944));
        assert!(cadence.admit(5_016_667));
    }

    #[test]
    fn gpu_backpressure_blocks_extra_capture_while_unread_frame_waits_without_affecting_cpu_mode() {
        let (send, receive) = mpsc::sync_channel::<u32>(1);
        let handoff = Handoff::default();
        let cadence = Cadence::new(60);

        assert!(!handoff.has_pending());
        // First GPU frame is admitted at t = 1 us and queued.
        assert!(should_admit_frame(
            true,
            false,
            false,
            true,
            handoff.has_pending(),
            &cadence,
            1
        ));
        handoff.deliver(10, &send);
        assert!(handoff.has_pending());

        // While unread frame 10 waits in `frames`, GPU mode rejects frame admission even past the next
        // cadence tick and does NOT advance `cadence.due`.
        let due_before = cadence.due.load(Ordering::Acquire);
        assert!(!should_admit_frame(
            true,
            false,
            false,
            true,
            handoff.has_pending(),
            &cadence,
            20_000
        ));
        assert_eq!(cadence.due.load(Ordering::Acquire), due_before);

        // CPU mode (`gpu_mode = false`) keeps replacing waiting frames when due.
        let cpu_cadence = Cadence::new(60);
        assert!(should_admit_frame(
            true,
            false,
            false,
            false,
            handoff.has_pending(),
            &cpu_cadence,
            1
        ));
        assert!(should_admit_frame(
            true,
            false,
            false,
            false,
            handoff.has_pending(),
            &cpu_cadence,
            20_000
        ));

        // Consuming frame 10 clears `pending`, so the very next GPU arrival at t = 20_000 us is admitted.
        assert_eq!(handoff.take(&receive, Duration::ZERO).unwrap(), Some(10));
        assert!(!handoff.has_pending());
        assert!(should_admit_frame(
            true,
            false,
            false,
            true,
            handoff.has_pending(),
            &cadence,
            20_000
        ));

        // Disconnected receiver clears `pending` cleanly.
        drop(receive);
        handoff.deliver(11, &send);
        assert!(!handoff.has_pending());
    }

    #[test]
    fn source_delivery_counts_cadence_paced_frames_even_when_held_or_encoder_busy() {
        let delivered = AtomicU64::new(0);
        let delivered_cadence = Cadence::new(60);
        let admit_cadence = Cadence::new(60);

        // Before capture is ready or after stop, nothing counts.
        record_source_delivery(false, false, &delivered_cadence, &delivered, 1);
        record_source_delivery(true, true, &delivered_cadence, &delivered, 1);
        assert_eq!(delivered.load(Ordering::Acquire), 0);

        // 144 Hz display for 1 second while GPU encoder is pending/held: delivered is capped at ~60,
        // while `admit_cadence` is untouched.
        let mut admitted = 0u64;
        for i in 0..144u64 {
            let now = 1 + i * 1_000_000 / 144;
            record_source_delivery(true, false, &delivered_cadence, &delivered, now);
            if should_admit_frame(true, false, true, true, true, &admit_cadence, now) {
                admitted += 1;
            }
        }
        assert_eq!(admitted, 0);
        assert_eq!(admit_cadence.due.load(Ordering::Acquire), 0);
        assert_eq!(delivered.load(Ordering::Acquire), 60);

        // 24 FPS film for 1 second on a 60 FPS share counts all 24 delivered frames.
        let film_delivered = AtomicU64::new(0);
        let film_cadence = Cadence::new(60);
        for i in 0..24u64 {
            let now = 1 + i * 1_000_000 / 24;
            record_source_delivery(true, false, &film_cadence, &film_delivered, now);
        }
        assert_eq!(film_delivered.load(Ordering::Acquire), 24);
    }

    #[test]
    fn source_state_classification_distinguishes_real_close_from_unexpected_capture_end() {
        let wgc_window = ClosePolicy {
            close_confirms_gone: false,
            poll_source_while_open: true,
        };
        let wgc_display = ClosePolicy {
            close_confirms_gone: false,
            poll_source_while_open: false,
        };
        let duplication_or_linux = ClosePolicy {
            close_confirms_gone: true,
            poll_source_while_open: false,
        };
        let short = Some(CLOSED_CONFIRM_GRACE.saturating_sub(Duration::from_millis(1)));
        let settled = Some(CLOSED_CONFIRM_GRACE);

        // User stop, source switch, or call leave stays quiet in every state.
        for policy in [wgc_window, wgc_display, duplication_or_linux] {
            for closed_event in [false, true] {
                for source_exists in [false, true] {
                    assert_eq!(
                        classify_source_state(true, closed_event, source_exists, policy, settled),
                        SourceState::Closed
                    );
                }
            }
        }

        // Running capture without a close event.
        assert_eq!(
            classify_source_state(false, false, true, wgc_window, None),
            SourceState::Alive
        );
        // A destroyed window ends quietly even before `GraphicsCaptureItem::Closed` is pumped.
        assert_eq!(
            classify_source_state(false, false, false, wgc_window, None),
            SourceState::Closed
        );
        // Display captures stay alive while no close signal has fired.
        assert_eq!(
            classify_source_state(false, false, true, wgc_display, None),
            SourceState::Alive
        );
        assert_eq!(
            classify_source_state(false, false, false, wgc_display, None),
            SourceState::Alive
        );
        assert_eq!(
            classify_source_state(false, false, true, duplication_or_linux, None),
            SourceState::Alive
        );

        // A genuinely closed window or removed display ends quietly immediately on `Closed`.
        assert_eq!(
            classify_source_state(false, true, false, wgc_window, Some(Duration::ZERO)),
            SourceState::Closed
        );
        assert_eq!(
            classify_source_state(false, true, false, wgc_display, Some(Duration::ZERO)),
            SourceState::Closed
        );

        // A window (or display) still mid-destruction when `Closed` arrives waits out the grace window.
        assert_eq!(
            classify_source_state(false, true, true, wgc_window, None),
            SourceState::Closing
        );
        assert_eq!(
            classify_source_state(false, true, true, wgc_window, short),
            SourceState::Closing
        );
        assert_eq!(
            classify_source_state(false, true, true, wgc_display, short),
            SourceState::Closing
        );
        // If `IsWindow` flips false during the grace window, it finishes quietly without an error.
        assert_eq!(
            classify_source_state(false, true, false, wgc_window, short),
            SourceState::Closed
        );

        // `Closed` while the window or display still exists past the grace window is a capture failure.
        assert_eq!(
            classify_source_state(false, true, true, wgc_window, settled),
            SourceState::Failed
        );
        assert_eq!(
            classify_source_state(false, true, true, wgc_display, settled),
            SourceState::Failed
        );

        // Desktop duplication (after DUPLICATION_OUTPUT_GONE) and Linux portal/PipeWire close quietly.
        assert_eq!(
            classify_source_state(false, true, false, duplication_or_linux, settled),
            SourceState::Closed
        );
        assert_eq!(
            classify_source_state(false, true, true, duplication_or_linux, settled),
            SourceState::Closed
        );
    }

    #[cfg(windows)]
    #[test]
    fn picker_thumbnail_captures_covered_window_without_wgc_and_without_leaking_handles() {
        use super::super::capture::CapturePolicy;
        use super::super::gdi;
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        let _guard = gdi::gdi_test_lock();
        gdi::tests::on_hidden_desktop(move || {
            // Green target window covered by a red window on top.
            let host = gdi::tests::PumpedWindowHost::spawn(vec![
                gdi::tests::TestWindowSpec {
                    x: 40,
                    y: 40,
                    w: 160,
                    h: 120,
                    rgb: (0, 220, 0),
                    ex_style: WS_EX_NOACTIVATE,
                },
                gdi::tests::TestWindowSpec {
                    x: 40,
                    y: 40,
                    w: 160,
                    h: 120,
                    rgb: (220, 0, 0),
                    ex_style: WS_EX_NOACTIVATE,
                },
            ]);
            let target = super::super::SourceId::Window(host.hwnds[0].0 as usize as u64);
            let deny_wgc = CapturePolicy {
                deny_wgc: true,
                fail_duplication: false,
                ..CapturePolicy::default()
            };
            let center_of = || {
                let first =
                    thumbnail_with_policy(target, 160, 120, deny_wgc).expect("first thumbnail");
                let rgba = first.cpu_bytes().expect("rgba bytes");
                let center = ((first.height / 2) * first.width + (first.width / 2)) as usize * 4;
                (rgba[center], rgba[center + 1], rgba[center + 2])
            };
            // A busy machine may paint the new windows a little later; until then they are black.
            let deadline = Instant::now() + Duration::from_secs(5);
            let (r, g, b) = loop {
                let color = center_of();
                if color != (0, 0, 0) || Instant::now() >= deadline {
                    break color;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            assert!(
                g > 180 && r < 40 && b < 40,
                "expected green target thumbnail, got RGBA=({r},{g},{b})"
            );

            // Even with `fail_duplication: false`, disabling GDI + WGC fails for both covered and uncovered windows
            // (proving window thumbnails never use cropped DXGI desktop duplication).
            let gdi_fail_dxgi_enabled = CapturePolicy {
                deny_wgc: true,
                fail_duplication: false,
                fail_gdi: true,
                ..CapturePolicy::default()
            };
            let uncovered = super::super::SourceId::Window(host.hwnds[1].0 as usize as u64);
            for window_source in [target, uncovered] {
                let err = thumbnail_with_policy(window_source, 160, 120, gdi_fail_dxgi_enabled)
                    .unwrap_err();
                if super::super::duplication::os_build()
                    >= super::super::duplication::GRAPHICS_CAPTURE_MIN_BUILD
                {
                    assert!(
                        matches!(err, Error::WindowsCaptureDenied),
                        "expected WindowsCaptureDenied, got {err:?}"
                    );
                }
            }

            // Repeated thumbnails must not grow the process GDI handle count.
            let before = gdi::process_gdi_object_count();
            for _ in 0..80 {
                let pic = thumbnail_with_policy(target, 160, 120, deny_wgc).expect("thumbnail");
                assert_eq!((pic.width, pic.height), (160, 120));
            }
            let after = gdi::process_gdi_object_count();
            assert!(
                after <= before + 16,
                "GDI handles grew across 80 picker thumbnails: before={before}, after={after}"
            );

            // A window with display affinity is never captured (unconditional — no vacuous `if`).
            let _excluded = gdi::TestDisplayAffinityGuard::exclude(host.hwnds[0]);
            assert!(thumbnail_with_policy(target, 160, 120, deny_wgc).is_err());
        });
    }

    #[cfg(windows)]
    #[test]
    fn worker_encodes_cpu_frames_from_window_fallback_on_hidden_desktop() {
        use super::super::capture::CapturePolicy;
        use super::super::gdi;
        use super::super::{Resolution, Source, SourceId};
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 320,
                h: 240,
                rgb: (30, 190, 90),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = Source {
                id: SourceId::Window(host.hwnds[0].0 as usize as u64),
                name: "Fallback test".into(),
                width: 320,
                height: 240,
                refresh_hz: 60,
                icon: None,
            };
            let settings = Settings::new(&source, Resolution::P480, 15, false, false).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let policy = CapturePolicy {
                deny_wgc: true,
                fail_duplication: true,
                ..CapturePolicy::default()
            };
            let encoded_count = Arc::new(AtomicU64::new(0));
            let seen = Arc::clone(&encoded_count);
            let worker = Worker::start_with_policy(
                settings,
                stop,
                policy,
                move |frame| {
                    if !frame.data.is_empty() {
                        seen.fetch_add(1, Ordering::AcqRel);
                    }
                },
                |_| {},
            )
            .expect("worker should start on window fallback when WGC is denied");

            let deadline = Instant::now() + Duration::from_secs(5);
            while encoded_count.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(
                encoded_count.load(Ordering::Acquire) >= 1,
                "expected encoded H.264 output from CPU fallback path"
            );
            assert!(worker.captured() >= 1);

            // Pause (hold) stops admitting new frames; drop stops cleanly.
            worker.hold(true);
            std::thread::sleep(Duration::from_millis(120));
            let captured_while_held = worker.captured();
            std::thread::sleep(Duration::from_millis(150));
            assert_eq!(worker.captured(), captured_while_held);
            drop(worker);
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_window_that_never_delivers_on_wgc_switches_to_fallback_after_five_seconds() {
        use super::super::capture::CapturePolicy;
        use super::super::duplication::Method;
        use super::super::gdi;
        use super::super::{Resolution, Source, SourceId};
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 320,
                h: 240,
                rgb: (10, 140, 220),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = Source {
                id: SourceId::Window(host.hwnds[0].0 as usize as u64),
                name: "Silent WGC test".into(),
                width: 320,
                height: 240,
                refresh_hz: 60,
                icon: None,
            };
            let settings = Settings::new(&source, Resolution::P480, 15, false, false).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let policy = CapturePolicy {
                fail_duplication: true,
                simulate_wgc_silent: true,
                ..CapturePolicy::default()
            };
            let encoded_count = Arc::new(AtomicU64::new(0));
            let seen = Arc::clone(&encoded_count);
            let worker = Worker::start_with_policy(
                settings,
                stop,
                policy,
                move |frame| {
                    if !frame.data.is_empty() {
                        seen.fetch_add(1, Ordering::AcqRel);
                    }
                },
                |_| {},
            )
            .expect("worker starts in simulated WGC");

            assert_eq!(worker.capture_method(), Method::GraphicsCapture);
            // Before 5 s the worker stays on WGC.
            std::thread::sleep(Duration::from_secs(2));
            assert_eq!(worker.capture_method(), Method::GraphicsCapture);
            assert_eq!(worker.captured(), 0);

            // After 5 s without any frame on an alive visible window, the same stream switches to WindowFallback.
            let deadline = Instant::now() + Duration::from_secs(6);
            while (worker.capture_method() != Method::WindowFallback
                || encoded_count.load(Ordering::Acquire) == 0)
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_eq!(worker.capture_method(), Method::WindowFallback);
            assert!(worker.captured() >= 1);
            assert!(encoded_count.load(Ordering::Acquire) >= 1);
            assert!(!worker.finished());
            assert_eq!(worker.error(), None);
            drop(worker);
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_still_window_that_already_delivered_stays_on_wgc_past_five_seconds() {
        use super::super::capture::CapturePolicy;
        use super::super::duplication::Method;
        use super::super::gdi;
        use super::super::{Resolution, Source, SourceId};
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 320,
                h: 240,
                rgb: (180, 120, 40),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = Source {
                id: SourceId::Window(host.hwnds[0].0 as usize as u64),
                name: "Still WGC test".into(),
                width: 320,
                height: 240,
                refresh_hz: 60,
                icon: None,
            };
            let settings = Settings::new(&source, Resolution::P480, 15, false, false).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let policy = CapturePolicy {
                fail_duplication: true,
                simulate_wgc_one_frame: true,
                ..CapturePolicy::default()
            };
            let encoded_count = Arc::new(AtomicU64::new(0));
            let seen = Arc::clone(&encoded_count);
            let worker = Worker::start_with_policy(
                settings,
                stop,
                policy,
                move |frame| {
                    if !frame.data.is_empty() {
                        seen.fetch_add(1, Ordering::AcqRel);
                    }
                },
                |_| {},
            )
            .expect("worker starts in simulated WGC");

            let first_deadline = Instant::now() + Duration::from_secs(3);
            while worker.captured() == 0 && Instant::now() < first_deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(worker.captured(), 1);
            assert_eq!(worker.capture_method(), Method::GraphicsCapture);

            // Wait past the 5 s stale threshold while the window stays still: must NOT switch to fallback.
            std::thread::sleep(Duration::from_millis(5_400));
            assert_eq!(worker.capture_method(), Method::GraphicsCapture);
            assert_eq!(worker.captured(), 1);
            assert!(
                encoded_count.load(Ordering::Acquire) >= 2,
                "idle repeats should keep the stream alive"
            );
            assert!(!worker.finished());
            assert_eq!(worker.error(), None);
            drop(worker);
        });
    }

    #[test]
    fn handoff_drain_drops_buffered_and_overflow_frames_before_teardown() {
        struct DropCount(Arc<AtomicU64>);
        impl Drop for DropCount {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::AcqRel);
            }
        }

        let dropped = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::sync_channel::<DropCount>(1);
        let handoff = Handoff::default();
        handoff.deliver(DropCount(Arc::clone(&dropped)), &tx);
        handoff.deliver(DropCount(Arc::clone(&dropped)), &tx);
        assert!(handoff.has_pending());
        assert_eq!(dropped.load(Ordering::Acquire), 0);

        handoff.drain(&rx);
        assert!(!handoff.has_pending());
        assert_eq!(dropped.load(Ordering::Acquire), 2);
        assert!(handoff.take(&rx, Duration::from_millis(1)).unwrap().is_none());
    }

    #[cfg(windows)]
    #[test]
    fn failing_wgc_refresh_at_two_seconds_switches_to_fallback_instead_of_killing_stream() {
        use super::super::capture::CapturePolicy;
        use super::super::duplication::Method;
        use super::super::gdi;
        use super::super::{Resolution, Source, SourceId};
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 320,
                h: 240,
                rgb: (20, 180, 140),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = Source {
                id: SourceId::Window(host.hwnds[0].0 as usize as u64),
                name: "Refresh fail WGC test".into(),
                width: 320,
                height: 240,
                refresh_hz: 60,
                icon: None,
            };
            let settings = Settings::new(&source, Resolution::P480, 15, false, false).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let policy = CapturePolicy {
                fail_duplication: true,
                simulate_wgc_silent: true,
                simulate_wgc_refresh_fail: true,
                ..CapturePolicy::default()
            };
            let encoded_count = Arc::new(AtomicU64::new(0));
            let seen = Arc::clone(&encoded_count);
            let worker = Worker::start_with_policy(
                settings,
                stop,
                policy,
                move |frame| {
                    if !frame.data.is_empty() {
                        seen.fetch_add(1, Ordering::AcqRel);
                    }
                },
                |_| {},
            )
            .expect("worker starts in simulated WGC");

            // At t = 2 s, `opening_window_step` triggers `Stale::Reset`, whose `refresh` returns `false`: the worker
            // must switch to `WindowFallback` instead of terminating with an error.
            let deadline = Instant::now() + Duration::from_secs(4);
            while (worker.capture_method() != Method::WindowFallback
                || encoded_count.load(Ordering::Acquire) == 0)
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_eq!(worker.capture_method(), Method::WindowFallback);
            assert!(encoded_count.load(Ordering::Acquire) >= 1);
            assert!(!worker.finished());
            assert_eq!(worker.error(), None);
            drop(worker);
        });
    }

    #[cfg(windows)]
    #[test]
    fn genuinely_black_gdi_window_produces_black_thumbnail() {
        use super::super::capture::CapturePolicy;
        use super::super::gdi;
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 160,
                h: 120,
                rgb: (0, 0, 0),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let target = super::super::SourceId::Window(host.hwnds[0].0 as usize as u64);
            let policy = CapturePolicy {
                deny_wgc: true,
                fail_duplication: true,
                ..CapturePolicy::default()
            };
            let pic = thumbnail_with_policy(target, 160, 120, policy)
                .expect("a genuinely black GDI window must still produce a black thumbnail");
            let rgba = pic.cpu_bytes().expect("rgba bytes");
            assert_eq!((pic.width, pic.height), (160, 120));
            assert!(
                rgba.chunks_exact(4).all(|px| px == [0, 0, 0, 255]),
                "expected solid opaque black RGBA thumbnail"
            );
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_wgc_window_delivering_black_and_cursor_switches_when_fallback_is_non_black() {
        use super::super::capture::CapturePolicy;
        use super::super::duplication::Method;
        use super::super::gdi;
        use super::super::{Resolution, Source, SourceId};
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 160,
                h: 120,
                rgb: (20, 200, 80),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = Source {
                id: SourceId::Window(host.hwnds[0].0 as usize as u64),
                name: "Black+cursor WGC test".into(),
                width: 160,
                height: 120,
                refresh_hz: 60,
                icon: None,
            };
            let settings = Settings::unlocked(&source, Resolution::P480, 5, true, false).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let policy = CapturePolicy {
                fail_duplication: true,
                simulate_wgc_black_cursor: true,
                ..CapturePolicy::default()
            };
            let encoded_count = Arc::new(AtomicU64::new(0));
            let seen = Arc::clone(&encoded_count);
            let worker = Worker::start_with_policy(
                settings,
                stop,
                policy,
                move |frame| {
                    if !frame.data.is_empty() {
                        seen.fetch_add(1, Ordering::AcqRel);
                    }
                },
                |_| {},
            )
            .expect("worker starts in simulated WGC");

            assert_eq!(worker.capture_method(), Method::GraphicsCapture);
            // Frames ARE arriving (moving cursor on black), so `wgc_no_frame_timeout` would never fire.
            std::thread::sleep(Duration::from_secs(2));
            assert_eq!(worker.capture_method(), Method::GraphicsCapture);
            assert!(
                worker.captured() >= 5,
                "expected continuous black+cursor frames before 5 s, got {}",
                worker.captured()
            );

            // After 5 s of continuous black+cursor frames, probing finds the real green window and switches.
            let deadline = Instant::now() + Duration::from_secs(6);
            while worker.capture_method() != Method::WindowFallback && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_eq!(worker.capture_method(), Method::WindowFallback);
            let before_fallback = encoded_count.load(Ordering::Acquire);
            let enc_deadline = Instant::now() + Duration::from_secs(3);
            while encoded_count.load(Ordering::Acquire) <= before_fallback
                && Instant::now() < enc_deadline
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(encoded_count.load(Ordering::Acquire) > before_fallback);
            assert!(!worker.finished());
            assert_eq!(worker.error(), None);
            drop(worker);
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_wgc_window_that_is_genuinely_black_stays_on_wgc_past_five_seconds() {
        use super::super::capture::CapturePolicy;
        use super::super::duplication::Method;
        use super::super::gdi;
        use super::super::{Resolution, Source, SourceId};
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 160,
                h: 120,
                rgb: (0, 0, 0),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = Source {
                id: SourceId::Window(host.hwnds[0].0 as usize as u64),
                name: "Genuinely black WGC test".into(),
                width: 160,
                height: 120,
                refresh_hz: 60,
                icon: None,
            };
            let settings = Settings::unlocked(&source, Resolution::P480, 5, true, false).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let policy = CapturePolicy {
                fail_duplication: true,
                simulate_wgc_black_cursor: true,
                ..CapturePolicy::default()
            };
            let encoded_count = Arc::new(AtomicU64::new(0));
            let seen = Arc::clone(&encoded_count);
            let worker = Worker::start_with_policy(
                settings,
                stop,
                policy,
                move |frame| {
                    if !frame.data.is_empty() {
                        seen.fetch_add(1, Ordering::AcqRel);
                    }
                },
                |_| {},
            )
            .expect("worker starts in simulated WGC");

            // Wait past the 5 s black detection + probe window: fallback also sees black, so WGC stays active.
            std::thread::sleep(Duration::from_millis(6_000));
            assert_eq!(worker.capture_method(), Method::GraphicsCapture);
            assert!(encoded_count.load(Ordering::Acquire) >= 10);
            assert!(!worker.finished());
            assert_eq!(worker.error(), None);
            drop(worker);
        });
    }

    #[cfg(windows)]
    #[test]
    fn a_black_exclusive_fullscreen_window_is_shown_only_while_it_owns_its_monitor() {
        use super::super::capture::CapturePolicy;
        use super::super::duplication::Method;
        use super::super::exclusive::{Blocked, Owned, simulate_gate};
        use super::super::gdi;
        use super::super::{Resolution, Source, SourceId};
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            // Black for the window fallback too, as a game in exclusive fullscreen is.
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 160,
                h: 120,
                rgb: (0, 0, 0),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let handle = host.hwnds[0].0 as usize as u64;
            let owned = Ok(Owned {
                monitor: 1,
                rect: gdi::ScreenRect {
                    left: 0,
                    top: 0,
                    right: 160,
                    bottom: 120,
                },
                exclusive: true,
                covered: false,
            });
            simulate_gate(handle, Err(Blocked::NotForeground));
            let source = Source {
                id: SourceId::Window(handle),
                name: "Exclusive fullscreen test".into(),
                width: 160,
                height: 120,
                refresh_hz: 60,
                icon: None,
            };
            let settings = Settings::unlocked(&source, Resolution::P480, 30, true, false).unwrap();
            let encoded_count = Arc::new(AtomicU64::new(0));
            let seen = Arc::clone(&encoded_count);
            let worker = Worker::start_with_policy(
                settings,
                Arc::new(AtomicBool::new(false)),
                CapturePolicy {
                    simulate_wgc_black_cursor: true,
                    ..CapturePolicy::default()
                },
                move |frame| {
                    if !frame.data.is_empty() {
                        seen.fetch_add(1, Ordering::AcqRel);
                    }
                },
                |_| {},
            )
            .expect("worker starts in simulated WGC");
            let wait_for = |method: Method, limit: Duration| {
                let start = Instant::now();
                while worker.capture_method() != method && start.elapsed() < limit {
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(worker.capture_method(), method);
                start.elapsed()
            };
            let wait_encoded = || {
                let before = encoded_count.load(Ordering::Acquire);
                let deadline = Instant::now() + Duration::from_secs(5);
                while encoded_count.load(Ordering::Acquire) < before + 5 {
                    assert!(Instant::now() < deadline, "the stream stopped");
                    std::thread::sleep(Duration::from_millis(20));
                }
            };

            // In the background it stays on graphics capture, however black it is.
            std::thread::sleep(Duration::from_secs(3));
            assert_eq!(worker.capture_method(), Method::GraphicsCapture);

            simulate_gate(handle, owned);
            wait_for(Method::ExclusiveWindow, Duration::from_secs(6));
            wait_encoded();
            // Longer than a failed run, so the next switch is not delayed.
            std::thread::sleep(Duration::from_millis(2_200));
            assert_eq!(worker.capture_method(), Method::ExclusiveWindow);

            // Another window in front, then the 1x1 size of a game in the background.
            simulate_gate(handle, Err(Blocked::Covered));
            wait_for(Method::GraphicsCapture, Duration::from_secs(2));
            simulate_gate(handle, Err(Blocked::NotCovering));
            wait_encoded();
            assert_eq!(worker.capture_method(), Method::GraphicsCapture);

            // Back in the game.
            simulate_gate(handle, owned);
            wait_for(Method::ExclusiveWindow, Duration::from_secs(3));
            wait_encoded();
            assert!(!worker.finished());
            assert_eq!(worker.error(), None);
            drop(worker);
        });
    }

    #[test]
    fn worker_trace_fires_once_per_first_frame_and_local_preview_outcome() {
        let mut trace = WorkerTrace::default();
        assert!(trace.record_first_frame());
        assert!(!trace.record_first_frame());

        assert!(trace.record_local(LocalPreviewOutcome::NoConsumer));
        assert!(!trace.record_local(LocalPreviewOutcome::NoConsumer));
        assert!(trace.record_local(LocalPreviewOutcome::Disabled));
        assert!(!trace.record_local(LocalPreviewOutcome::Disabled));
        assert!(trace.record_local(LocalPreviewOutcome::Delivered));
        assert!(!trace.record_local(LocalPreviewOutcome::Delivered));
    }
}
