//! The second voice connection of a Go Live stream, for the sender and for a watcher: its own control socket and UDP
//! path, its own DAVE group, and either the screen going out or the stream arriving.
//!
//! Adapted from Serein `crates/discord-voice/src/transport.rs` (`run_stream`, `run_inner`), MIT OR Apache-2.0, and
//! from this crate's `session::run`, whose socket, heartbeat, discovery and DAVE handling it repeats in a smaller
//! shape (the call loop interleaves audio devices and the mixer too tightly to share one function).
use crate::{
    DisconnectReason, clock,
    dave::{Dave, PrepareOutcome},
    mixer::Mixer,
    playout::CallPlayout,
    rtc_stats::{
        InboundAudioStats, InboundUserStats, InboundVideoStats, OutboundAudioStats, OutboundStats,
        OutboundVideoStats, RemoteWantsTracker, ScreenshareStats, StreamStats, TransportStats,
    },
    rtp::{self, Mode, Transport},
    session::{
        DISCOVERY_TIMEOUT, HELLO_TIMEOUT, MAX_RESUMES, NEGOTIATION, OpenedSocket, PEER_GRACE,
        RENEGOTIATION, RESUME_WINDOW, Socket, UDP_KEEPALIVE, UdpFailures, close_code_is_resumable,
        discovery_retry, log_ws_close, log_ws_stage_err, log_ws_stage_ok, open_with_stages,
        rebind_udp, refuse, sanitized_ws_error, send_or_resume, text, text_or_resume,
        transient_receive, ws_resume_backoff,
    },
    signal::{self, CLOSE_DISCONNECTED, CodecTable, Context, DaveAt, Limits, VideoCodec},
    streams::{Role, StreamJoin},
    video::{
        RemoteFrame, VideoHub, VideoSource,
        receive::{self, Decoders, Receivers},
        sender::{CALL_START_BITRATE, VideoSender},
    },
};
use dc_media::{
    EncodedFrame,
    screen::{self, AudioChunk},
    synthetic::{self, Synthetic},
};
use dc_proto::voice_op::{VoiceOp, close};
use futures_util::StreamExt;
use opus2::{Application, Bitrate, Channels, Encoder};
use std::{
    collections::{HashMap, VecDeque},
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, watch},
    time::{Instant, timeout},
};
use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};
use tracing::{debug, info, warn};
use zeroize::Zeroizing;

const SCREEN_CAPTURE_ENDED: &str = "Screen capture ended";
const SCREEN_CAPTURE_FAILED: &str = "Screen capture could not start";
pub(crate) const SCREEN_CAPTURE_DENIED: &str = "Windows denied screen capture access";
const DEVICE_CAPTURE_FAILED: &str = "Capture device could not start";
const DEVICE_CAPTURE_BUSY: &str = "Capture device is already in use by another app";
const DEVICE_CAPTURE_DENIED: &str = "Camera access is blocked by system privacy settings";
const DEVICE_CAPTURE_NOT_FOUND: &str = "Capture device was not found or was disconnected";
const DEVICE_CAPTURE_ENDED: &str = "Capture device stream ended unexpectedly";
const DEVICE_CAPTURE_UNPLUGGED: &str = "Capture device was disconnected";

fn capture_start_error(error: &dc_media::Error) -> &'static str {
    if matches!(error, dc_media::Error::WindowsCaptureDenied) {
        SCREEN_CAPTURE_DENIED
    } else {
        SCREEN_CAPTURE_FAILED
    }
}

fn device_start_error(error: &dc_media::Error) -> &'static str {
    if matches!(error, dc_media::Error::DeviceDisconnected(_)) {
        return DEVICE_CAPTURE_NOT_FOUND;
    }
    let text = error.to_string();
    if text == dc_media::camera::NOT_FOUND {
        DEVICE_CAPTURE_NOT_FOUND
    } else if text == dc_media::camera::BUSY {
        DEVICE_CAPTURE_BUSY
    } else if text == dc_media::camera::DENIED {
        DEVICE_CAPTURE_DENIED
    } else {
        DEVICE_CAPTURE_FAILED
    }
}

/// Specific user-facing message when a capture-device stream fails to start or ends due to device loss.
pub fn device_stream_error(reason: &DisconnectReason) -> Option<&'static str> {
    let DisconnectReason::Failed(text) = reason else {
        return None;
    };
    [
        DEVICE_CAPTURE_FAILED,
        DEVICE_CAPTURE_BUSY,
        DEVICE_CAPTURE_DENIED,
        DEVICE_CAPTURE_NOT_FOUND,
        DEVICE_CAPTURE_ENDED,
        DEVICE_CAPTURE_UNPLUGGED,
    ]
    .into_iter()
    .find(|known| known == text)
}

const NO_SOURCE: &str = "A stream sender needs a source";
const PACER_STOPPED: &str = "Pacer clock stopped";
const MEDIA_CLOCK_STOPPED: &str = "Media clock stopped";
/// The server stopped hearing the stream's media and fresh sockets did not bring it back: NO_ROUTE.
const NO_FEEDBACK_ROUTE: &str = "Discord voice found no route to the server; reconnecting";

/// Whether a stream connection ended for a reason of this machine (its capture, its clocks, a stop asked for) rather
/// than of its socket. Module 921747 `_handleDisconnect` reconnects after a socket disconnect; a sender whose capture
/// is gone has nothing to reconnect with, so its stream ends instead.
pub fn ended_locally(reason: &DisconnectReason) -> bool {
    match reason {
        DisconnectReason::Requested => true,
        DisconnectReason::Failed(text) => [
            SCREEN_CAPTURE_ENDED,
            SCREEN_CAPTURE_FAILED,
            SCREEN_CAPTURE_DENIED,
            DEVICE_CAPTURE_FAILED,
            DEVICE_CAPTURE_BUSY,
            DEVICE_CAPTURE_DENIED,
            DEVICE_CAPTURE_NOT_FOUND,
            DEVICE_CAPTURE_ENDED,
            DEVICE_CAPTURE_UNPLUGGED,
            NO_SOURCE,
            PACER_STOPPED,
            MEDIA_CLOCK_STOPPED,
        ]
        .contains(text),
        DisconnectReason::Kicked | DisconnectReason::Closed(_) => false,
    }
}

/// A capture device Go Live source (`cameraSettings` of modules 742527, 754712, 31595).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceSource {
    pub settings: dc_media::camera::DeviceStreamSettings,
    /// Optional audio input device name (`dc_voice::input_devices()`), ignored when `sound` is false.
    pub audio_device: Option<String>,
    pub sound: bool,
}

/// What a stream sender shows.
#[derive(Clone, Debug)]
pub enum StreamSource {
    /// A display or window with the picker's settings (`dc_media::screen`).
    Screen(screen::Settings),
    /// A capture device (`dc_media::camera`) with optional audio input endpoint.
    Device(DeviceSource),
    /// A moving test pattern, for capture-only runs that must not touch the real screen.
    Synthetic {
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
    },
}

impl StreamSource {
    fn kind_label(&self) -> &'static str {
        match self {
            Self::Screen(_) => "screen",
            Self::Device(_) => "device",
            Self::Synthetic { .. } => "synthetic",
        }
    }

    fn limits(&self) -> Limits {
        match self {
            Self::Screen(s) => Limits {
                bitrate: s.bitrate,
                framerate: s.fps,
                width: s.width,
                height: s.height,
                resolution: s.max_resolution,
            },
            Self::Device(d) => Limits {
                bitrate: d.settings.bitrate,
                framerate: d.settings.fps,
                width: d.settings.width,
                height: d.settings.height,
                resolution: d.settings.max_resolution,
            },
            Self::Synthetic {
                width,
                height,
                fps,
                bitrate,
            } => Limits {
                bitrate: *bitrate,
                framerate: *fps,
                width: *width,
                height: *height,
                resolution: Some((*width, *height)),
            },
        }
    }
}

/// App-facing events of one stream connection.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamEvent {
    /// The voice connection and its DAVE group are up. A sender still waits for a viewer before media flows.
    Connected,
    /// The sender's first keyframe left, or the watcher's first picture is on its way: the stream is live.
    Live { privacy_code: Option<String> },
    /// A JPEG thumbnail of the stream (at most 512 x 288) for `POST /streams/<key>/preview`.
    Preview { jpeg: Vec<u8> },
    /// The watched stream's owner announced its video (op 12 on the stream connection): its picture has a stream id
    /// now (`RTC_CONNECTION_VIDEO` of module 803301), though no frame may have arrived yet.
    Video,
    /// What the watched stream says it sends at most (`max_resolution`, `max_framerate` of its op 12): the height,
    /// `None` for the source's own, and the frames per second.
    Quality { height: Option<u32>, fps: u32 },
    /// Another participant of the stream connection came or went (viewers of a sent stream).
    Participants { count: usize },
    /// ScreenCaptureKit could not start the sender's capture.
    #[cfg(target_os = "macos")]
    ScreenCaptureFailed { reason: String },
    /// ScreenCaptureKit opened the share with video only after system audio failed.
    #[cfg(target_os = "macos")]
    ScreenAudioUnavailable,
    /// The sender's capture or the connection ended. Always the last event, unless the task was aborted.
    Ended { reason: DisconnectReason },
}

#[derive(Clone, Debug, Default)]
pub(crate) struct StreamControlState {
    pub stop: bool,
    pub paused: bool,
    /// Whether the sender uploads previews (`audio.stream_previews`).
    pub previews: bool,
    /// Whether the sender reads back frames for its own local preview tile.
    pub local_preview: bool,
    /// Pending in-place source/quality/audio switch tagged with a monotonic sequence number.
    pub reconfigure: Option<(u64, StreamSource)>,
}

struct DeviceCapture {
    /// Dropped before `video` so audio callbacks stop before the capture worker shuts down.
    audio: Option<crate::audio::DeviceAudioCapture>,
    video: dc_media::camera::StreamWorker,
    soundshare_failed: bool,
}

enum Capture {
    Screen(screen::Worker),
    Device(DeviceCapture),
    Synthetic(Synthetic, u32, u32),
    /// The call simulator's share (`sim` feature): it stands in for the screen, rate control included.
    #[cfg(feature = "sim")]
    Sim(SimShare),
}

struct CapturedFrame {
    epoch: u64,
    frame: EncodedFrame,
}

fn sync_capture_epoch(epoch: &mut u64, current: u64, sender: Option<&mut VideoSender>) -> bool {
    if *epoch == current {
        return false;
    }
    *epoch = current;
    if let Some(sender) = sender {
        sender.clear();
    }
    true
}

/// A simulated share and the tone its stream audio carries; the tone stops with it.
#[cfg(feature = "sim")]
struct SimShare {
    source: dc_media::sim::Source,
    tone: Arc<AtomicBool>,
}

#[cfg(feature = "sim")]
impl Drop for SimShare {
    fn drop(&mut self) {
        self.tone.store(false, Ordering::Release);
    }
}

/// The call simulator's capture (`sim` feature): whatever was asked for, a screen or the test pattern, becomes a
/// simulated share of the same size, rate and limits, drawing what the session's plan says (moving content by default),
/// with its tone as the stream's audio.
#[cfg(feature = "sim")]
fn start_simulated_capture(
    plan: crate::sim::Plan,
    source: StreamSource,
    frames: mpsc::Sender<CapturedFrame>,
    audio: mpsc::Sender<AudioChunk>,
    dropped: Arc<AtomicBool>,
) -> Result<Capture, &'static str> {
    let limits = source.limits();
    let content = plan.share.unwrap_or(dc_media::sim::Content::Motion);
    let video = move |frame: EncodedFrame| {
        if frames.try_send(CapturedFrame { epoch: 0, frame }).is_err() {
            dropped.store(true, Ordering::Release);
        }
    };
    let started = dc_media::sim::Source::start(
        content,
        limits.width,
        limits.height,
        limits.framerate,
        CALL_START_BITRATE.min(limits.bitrate),
        video,
    )
    .map_err(|_| "Simulated share could not start")?;
    let tone = Arc::new(AtomicBool::new(true));
    let with_sound = match &source {
        StreamSource::Screen(s) => s.audio,
        StreamSource::Device(d) => d.sound,
        StreamSource::Synthetic { .. } => true,
    };
    if with_sound && let Some(hz) = plan.share_tone_hz {
        let running = tone.clone();
        let _ = std::thread::Builder::new()
            .name("dc-voice-sim-share-tone".into())
            .spawn(move || {
                let mut phase = 0.0f32;
                let mut next = std::time::Instant::now();
                while running.load(Ordering::Acquire) {
                    let mono = crate::sim::tone(hz, 0.25, &mut phase);
                    let samples = mono.iter().flat_map(|sample| [*sample, *sample]).collect();
                    let _ = audio.try_send(AudioChunk { samples });
                    next += Duration::from_millis(20);
                    let now = std::time::Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else {
                        next = now;
                    }
                }
            });
    }
    Ok(Capture::Sim(SimShare {
        source: started,
        tone,
    }))
}

/// The capture service and the audio driver can block on close. Keep servicing
/// the socket and the media clock, but never open another encoder over a
/// session whose shutdown we could not confirm.
struct CaptureStop {
    started: Instant,
    done: tokio::sync::oneshot::Receiver<bool>,
}

impl CaptureStop {
    const LIMIT: Duration = Duration::from_secs(5);

    fn start(stop: impl FnOnce() -> bool + Send + 'static) -> Result<Self, &'static str> {
        let started = Instant::now();
        let (send, done) = tokio::sync::oneshot::channel();
        // A stuck audio driver must not hold up shutdown of the Tokio runtime.
        std::thread::Builder::new()
            .name("dc-voice-stop-capture".into())
            .spawn(move || {
                let _ = send.send(stop());
            })
            .map_err(|_| {
                warn!("could not start screen capture shutdown");
                SCREEN_CAPTURE_FAILED
            })?;
        Ok(Self { started, done })
    }

    fn finished(&mut self, now: Instant) -> Result<bool, &'static str> {
        use tokio::sync::oneshot::error::TryRecvError;
        let elapsed = now.saturating_duration_since(self.started);
        match self.done.try_recv() {
            Ok(true) => {
                debug!(?elapsed, "previous stream capture released");
                Ok(true)
            }
            Err(TryRecvError::Empty) if elapsed < Self::LIMIT => Ok(false),
            outcome => {
                warn!(
                    ?elapsed,
                    ?outcome,
                    "ending share without opening a second capture"
                );
                Err(SCREEN_CAPTURE_FAILED)
            }
        }
    }
}

impl Capture {
    fn frame_epoch(&self) -> u64 {
        #[cfg(target_os = "macos")]
        if let Self::Screen(worker) = self {
            return worker.frame_epoch();
        }
        0
    }

    fn stop_for_replacement(self) -> bool {
        match self {
            #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
            Self::Screen(worker) => worker.stop_for_replacement(CaptureStop::LIMIT),
            Self::Device(device) => {
                drop(device.audio);
                device.video.stop_for_replacement(CaptureStop::LIMIT)
            }
            other => {
                drop(other);
                true
            }
        }
    }

    fn force_keyframe(&self) {
        match self {
            Self::Screen(worker) => worker.force_keyframe(),
            Self::Device(device) => device.video.force_keyframe(),
            Self::Synthetic(source, ..) => source.force_keyframe(),
            #[cfg(feature = "sim")]
            Self::Sim(share) => share.source.force_keyframe(),
        }
    }
    fn set_bitrate(&self, bitrate: u32) {
        match self {
            Self::Screen(worker) => worker.set_bitrate(bitrate),
            Self::Device(device) => device.video.set_bitrate(bitrate),
            Self::Synthetic(..) => {}
            #[cfg(feature = "sim")]
            Self::Sim(share) => share.source.set_bitrate(bitrate),
        }
    }
    /// The congestion window drops one picture in `interval` before encoding. The synthetic and simulated sources
    /// encode every picture.
    fn drop_every(&self, interval: Option<u32>) {
        match self {
            Self::Screen(worker) => worker.drop_every(interval),
            Self::Device(device) => device.video.drop_every(interval),
            Self::Synthetic(..) => {}
            #[cfg(feature = "sim")]
            Self::Sim(_) => {}
        }
    }
    fn hold(&self, held: bool) {
        match self {
            Self::Screen(worker) => worker.hold(held),
            Self::Device(device) => device.video.hold(held),
            Self::Synthetic(..) => {}
            #[cfg(feature = "sim")]
            Self::Sim(share) => share.source.hold(held),
        }
    }
    fn set_codec(&self, codec: VideoCodec) {
        match self {
            Self::Screen(worker) => worker.set_codec(codec.to_media()),
            Self::Device(device) => device.video.set_codec(codec.to_media()),
            Self::Synthetic(..) => {}
            #[cfg(feature = "sim")]
            Self::Sim(_) => {}
        }
    }
    fn take_codec_failure(&self) -> Option<VideoCodec> {
        match self {
            Self::Screen(worker) => worker
                .take_codec_failure()
                .and_then(VideoCodec::from_media),
            Self::Device(device) => device
                .video
                .take_codec_failure()
                .and_then(VideoCodec::from_media),
            Self::Synthetic(..) => None,
            #[cfg(feature = "sim")]
            Self::Sim(_) => None,
        }
    }
    fn encoder_name(&self) -> &'static str {
        let backend = match self {
            Self::Screen(worker) => worker.backend(),
            Self::Device(device) => device.video.backend(),
            Self::Synthetic(..) => return "OpenH264",
            #[cfg(feature = "sim")]
            Self::Sim(_) => return "Simulated",
        };
        #[cfg(windows)]
        if backend == Some(dc_media::Backend::Hardware) {
            return "MediaFoundation";
        }
        #[cfg(target_os = "macos")]
        if backend == Some(dc_media::Backend::Hardware) {
            return "VideoToolbox";
        }
        #[cfg(target_os = "linux")]
        if backend == Some(dc_media::Backend::Hardware) {
            return "GStreamer";
        }
        let _ = backend;
        "OpenH264"
    }
    fn effective_limits(&self, source: &StreamSource) -> Limits {
        let mut limits = source.limits();
        if let Self::Device(device) = self {
            let (width, height) = device.video.dimensions();
            limits.width = width;
            limits.height = height;
            limits.resolution = Some(device.video.max_resolution());
        }
        limits
    }

    fn soundshare_failed(&self) -> bool {
        match self {
            Self::Screen(worker) => worker.soundshare_failed(),
            Self::Device(device) => {
                device.soundshare_failed
                    || device
                        .audio
                        .as_ref()
                        .is_some_and(crate::audio::DeviceAudioCapture::failed)
            }
            Self::Synthetic(..) => false,
            #[cfg(feature = "sim")]
            Self::Sim(_) => false,
        }
    }

    fn screenshare_stats(&self) -> Option<ScreenshareStats> {
        match self {
            Self::Screen(worker) => Some(ScreenshareStats {
                screenshare_frames: worker.captured(),
                hdr_frames: worker.hdr_frames(),
                hdr_capable: worker.hdr_capable(),
            }),
            Self::Device(device) => Some(ScreenshareStats {
                screenshare_frames: device.video.captured(),
                hdr_frames: 0,
                hdr_capable: false,
            }),
            Self::Synthetic(..) => None,
            #[cfg(feature = "sim")]
            Self::Sim(_) => None,
        }
    }

    fn delivered(&self) -> u64 {
        match self {
            Self::Screen(worker) => worker.delivered(),
            Self::Device(device) => device.video.delivered(),
            Self::Synthetic(source, ..) => source.produced(),
            #[cfg(feature = "sim")]
            Self::Sim(share) => {
                let (produced, skipped, _) = share.source.counts();
                produced.saturating_add(skipped)
            }
        }
    }
    /// The owner's own tile shows what the encoder takes, every picture, as the native engine's local video sink does
    /// (the self stream tile of module 555148 renders the stream's own video). Only the test pattern keeps the timed
    /// preview of `LOCAL_PREVIEW_INTERVAL`.
    fn show_locally(&self, hub: VideoHub, owner: u64) -> bool {
        match self {
            Self::Screen(worker) => {
                let bt709 = worker.local_bt709_flag();
                let trace = LocalHubTrace::default();
                worker.set_local_sink(Some(Arc::new(move |picture| {
                    deliver_local_preview(&hub, owner, picture, bt709.load(Ordering::Acquire), &trace);
                })));
                true
            }
            Self::Device(device) => {
                device.video.set_local_sink(Some(Arc::new(move |picture| {
                    if hub.has_sink() {
                        hub.deliver(RemoteFrame {
                            user: owner,
                            source: VideoSource::Stream(owner),
                            picture,
                            colour: dc_media::Colour::default(),
                        });
                    }
                })));
                true
            }
            Self::Synthetic(..) => false,
            #[cfg(feature = "sim")]
            Self::Sim(share) => {
                share.source.set_local_sink(Some(Arc::new(move |picture| {
                    if hub.has_sink() {
                        hub.deliver(RemoteFrame {
                            user: owner,
                            source: VideoSource::Stream(owner),
                            picture,
                            colour: dc_media::Colour::default(),
                        });
                    }
                })));
                true
            }
        }
    }
    fn set_local_preview_enabled(&self, enabled: bool) {
        match self {
            Self::Screen(worker) => worker.set_local_preview_enabled(enabled),
            Self::Device(device) => device.video.set_local_preview_enabled(enabled),
            Self::Synthetic(..) => {}
            #[cfg(feature = "sim")]
            Self::Sim(share) => share.source.set_local_preview_enabled(enabled),
        }
    }
    fn preview(&self) -> Option<dc_media::Picture> {
        match self {
            Self::Screen(worker) => worker.take_preview(),
            Self::Device(device) => device.video.take_preview(),
            Self::Synthetic(_, width, height) => {
                let yuv = synthetic::pattern_i420(*width, *height, 0);
                let picture =
                    dc_media::Picture::from_bytes(*width, *height, dc_media::Layout::I420, yuv);
                picture
                    .to_rgba()
                    .and_then(|rgba| dc_media::Picture::rgba(*width, *height, rgba))
            }
            #[cfg(feature = "sim")]
            Self::Sim(share) => share.source.take_preview(),
        }
    }
    fn end_reason(&self) -> Option<DisconnectReason> {
        match self {
            Self::Screen(worker) => worker.finished().then(|| {
                let closed = worker.source_closed();
                if closed {
                    debug!(
                        captured = worker.captured(),
                        encoded = worker.encoded(),
                        "shared window or display closed"
                    );
                } else {
                    warn!(
                        error = ?worker.error(),
                        captured = worker.captured(),
                        encoded = worker.encoded(),
                        backend = ?worker.backend(),
                        fallback = worker.fell_back(),
                        "stream capture stopped unexpectedly"
                    );
                }
                capture_end_reason(closed)
            }),
            Self::Device(device) => device.video.finished().then(|| {
                let unplugged = device.video.unplugged();
                let error = device.video.error();
                if unplugged {
                    warn!(
                        captured = device.video.captured(),
                        encoded = device.video.encoded(),
                        "capture device disconnected mid-stream"
                    );
                    DisconnectReason::Failed(DEVICE_CAPTURE_UNPLUGGED)
                } else if let Some(error) = error {
                    warn!(
                        %error,
                        captured = device.video.captured(),
                        encoded = device.video.encoded(),
                        backend = ?device.video.backend(),
                        "capture device stream ended unexpectedly"
                    );
                    DisconnectReason::Failed(DEVICE_CAPTURE_ENDED)
                } else {
                    DisconnectReason::Requested
                }
            }),
            Self::Synthetic(source, ..) => source.finished().then(|| capture_end_reason(false)),
            #[cfg(feature = "sim")]
            Self::Sim(share) => share.source.finished().then(|| capture_end_reason(false)),
        }
    }
}

/// One-shot diagnostic latches for local stream preview handoff into [`VideoHub`].
#[derive(Default)]
struct LocalHubTrace {
    delivered: AtomicBool,
    no_sink: AtomicBool,
}

impl LocalHubTrace {
    fn claim(flag: &AtomicBool) -> bool {
        !flag.load(Ordering::Relaxed) && !flag.swap(true, Ordering::Relaxed)
    }

    fn record_delivered(&self) -> bool {
        Self::claim(&self.delivered)
    }

    fn record_no_sink(&self) -> bool {
        Self::claim(&self.no_sink)
    }
}

fn deliver_local_preview(
    hub: &VideoHub,
    owner: u64,
    picture: dc_media::Picture,
    bt709: bool,
    trace: &LocalHubTrace,
) -> bool {
    if hub.has_sink() {
        let (width, height) = (picture.width, picture.height);
        hub.deliver(RemoteFrame {
            user: owner,
            source: VideoSource::Stream(owner),
            picture,
            colour: dc_media::Colour {
                bt709,
                ..dc_media::Colour::default()
            },
        });
        if trace.record_delivered() {
            debug!(width, height, "stream local preview delivered to video hub");
        }
        true
    } else {
        if trace.record_no_sink() {
            debug!("stream local preview dropped: no video sink");
        }
        false
    }
}

fn source_overrides(source: Option<&StreamSource>) -> screen::Overrides {
    match source {
        Some(StreamSource::Screen(s)) => s.overrides,
        Some(StreamSource::Device(d)) => d.settings.overrides,
        _ => screen::Overrides::default(),
    }
}

/// Starts the capture on a blocking thread. Frames and system audio go to the loop through bounded channels and are
/// dropped when it is behind; a dropped picture sets `dropped`, so the loop asks for a keyframe (the pictures after it
/// predict from one the viewers never got).
/// Starting bitrate for a Go Live stream: high-tier shares (> 720p or > 30 fps, 9 Mb/s cap) open at 2 Mb/s so the
/// hardware encoder's initial frames stay crisp at 60 fps without choking the pacer and the first exponential probe pair
/// reaches 9 Mb/s in one round; standard shares start at `CALL_START_BITRATE`.
/// Fresh RTT for the Go Live sender, preferring the video SSRC's receiver reports and falling back to the
/// connection's audio SSRC before the first video report arrives (matching `session.rs` for the camera).
fn stream_round_trip(
    loss_tracker: &crate::outbound_loss::OutboundLossTracker,
    video_ssrc: u32,
    audio_ssrc: u32,
    now: Instant,
) -> Option<Duration> {
    loss_tracker
        .receiver_rtt(video_ssrc, now)
        .or_else(|| loss_tracker.receiver_rtt(audio_ssrc, now))
}

fn stream_start_bitrate(max_bitrate: u32) -> u32 {
    if max_bitrate > screen::BITRATE_STANDARD {
        2_000_000.min(max_bitrate)
    } else {
        CALL_START_BITRATE.min(max_bitrate)
    }
}

// Keep native errors in the debug log. Disconnect reasons leave this
// thread and must remain static, free of window titles and identifiers.
fn capture_end_reason(source_closed: bool) -> DisconnectReason {
    if source_closed {
        DisconnectReason::Requested
    } else {
        DisconnectReason::Failed(SCREEN_CAPTURE_ENDED)
    }
}

/// Bounded retry window when a capture device is transiently `BUSY` (e.g. during
/// `STREAM_SERVER_UPDATE` reconnect while the previous connection is closing its handle).
const DEVICE_BUSY_RETRY_TIMEOUT: Duration = Duration::from_millis(2500);
const DEVICE_BUSY_RETRY_STEP: Duration = Duration::from_millis(125);

fn start_device_with_busy_retry<T>(
    timeout: Duration,
    step: Duration,
    mut start: impl FnMut() -> dc_media::Result<T>,
) -> dc_media::Result<T> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match start() {
            Ok(worker) => return Ok(worker),
            Err(error)
                if error.to_string() == dc_media::camera::BUSY
                    && std::time::Instant::now() < deadline =>
            {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                std::thread::sleep(step.min(remaining));
            }
            Err(error) => return Err(error),
        }
    }
}

#[cfg_attr(target_os = "macos", allow(clippy::too_many_arguments))]
fn start_capture(
    source: StreamSource,
    active_codec: VideoCodec,
    initial_bitrate: Option<u32>,
    frames: mpsc::Sender<CapturedFrame>,
    audio: mpsc::Sender<AudioChunk>,
    clips: Option<dc_clips::Tap>,
    dropped: Arc<AtomicBool>,
    #[cfg(target_os = "macos")] events: &mpsc::UnboundedSender<StreamEvent>,
) -> Result<Capture, &'static str> {
    // Only H.264 streams attach to `dc_clips::recorder()`. HEVC/AV1 streams leave the clip buffer
    // untouched so standalone H.264 game clip capture keeps recording without interruption.
    let make_video_tagged = || {
        let video_tap = clips.clone();
        let frames = frames.clone();
        let dropped = dropped.clone();
        move |epoch, frame: EncodedFrame| {
            if frame.codec == dc_media::VideoCodec::H264
                && let Some(tap) = video_tap.as_ref()
            {
                tap.push_video(&frame);
            }
            if frames.try_send(CapturedFrame { epoch, frame }).is_err() {
                dropped.store(true, Ordering::Release);
            }
        }
    };
    let make_video = || {
        let video = make_video_tagged();
        move |frame: EncodedFrame| video(0, frame)
    };
    let audio_tap = clips.clone();
    let sound = move |chunk: AudioChunk| {
        if let Some(tap) = audio_tap.as_ref() {
            tap.push_audio(dc_clips::Track::Application, &chunk.samples);
        }
        let _ = audio.try_send(chunk);
    };
    match source {
        StreamSource::Screen(mut settings) => {
            settings.codec = active_codec.to_media();
            let start = initial_bitrate
                .map(|bps| {
                    bps.clamp(
                        screen::BITRATE_OVERRIDE_MIN.min(settings.bitrate),
                        settings.bitrate,
                    )
                })
                .unwrap_or_else(|| {
                    settings.overrides.start_bitrate.map_or_else(
                        || stream_start_bitrate(settings.bitrate),
                        |s| {
                            s.clamp(
                                settings.effective_min_bitrate().min(settings.bitrate),
                                settings.bitrate,
                            )
                        },
                    )
                });
            #[cfg(target_os = "macos")]
            let worker = screen::Worker::start_at_tagged(settings, start, make_video_tagged(), sound);
            #[cfg(any(windows, target_os = "linux"))]
            let worker = screen::Worker::start_at(settings, start, make_video(), sound);
            #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
            let worker = screen::Worker::start(settings, make_video(), sound);
            worker
                .map(|worker| {
                    worker.set_bitrate(start);
                    Capture::Screen(worker)
                })
                .map_err(|error| {
                    warn!(
                        %error,
                        codec = active_codec.wire_name(),
                        width = settings.width,
                        height = settings.height,
                        fps = settings.fps,
                        "stream capture could not start"
                    );
                    #[cfg(target_os = "macos")]
                    let _ = events.send(StreamEvent::ScreenCaptureFailed {
                        reason: error.to_string(),
                    });
                    capture_start_error(&error)
                })
        }
        StreamSource::Device(device) => {
            let mut settings = device.settings;
            settings.codec = active_codec.to_media();
            let start = initial_bitrate
                .map(|bps| {
                    bps.clamp(
                        screen::BITRATE_OVERRIDE_MIN.min(settings.bitrate),
                        settings.bitrate,
                    )
                })
                .unwrap_or_else(|| {
                    settings.overrides.start_bitrate.map_or_else(
                        || stream_start_bitrate(settings.bitrate),
                        |s| {
                            s.clamp(
                                settings.effective_min_bitrate().min(settings.bitrate),
                                settings.bitrate,
                            )
                        },
                    )
                });
            let worker = start_device_with_busy_retry(
                DEVICE_BUSY_RETRY_TIMEOUT,
                DEVICE_BUSY_RETRY_STEP,
                || dc_media::camera::StreamWorker::start_at(settings.clone(), start, make_video()),
            )
            .map_err(|error| {
                warn!(
                    %error,
                    codec = active_codec.wire_name(),
                    width = settings.width,
                    height = settings.height,
                    fps = settings.fps,
                    "capture device stream could not start"
                );
                device_start_error(&error)
            })?;
            worker.set_bitrate(start);
            let (audio_capture, soundshare_failed) = if device.sound {
                match crate::audio::DeviceAudioCapture::start(device.audio_device, sound) {
                    Ok(capture) => (Some(capture), false),
                    Err(error) => {
                        warn!(%error, "capture device audio input did not start");
                        (None, true)
                    }
                }
            } else {
                (None, false)
            };
            Ok(Capture::Device(DeviceCapture {
                audio: audio_capture,
                video: worker,
                soundshare_failed,
            }))
        }
        StreamSource::Synthetic {
            width,
            height,
            fps,
            bitrate,
        } => {
            if let Some(tap) = clips.clone() {
                test_tone(tap);
            }
            Synthetic::start(width, height, fps, bitrate, make_video())
                .map(|source| Capture::Synthetic(source, width, height))
                .map_err(|_| "Test source could not start")
        }
    }
}

/// The test pattern has no audio, so a clip cut from it would have no audio track to check. This gives the clip
/// buffer (only the buffer: nothing goes to the network) a 440 Hz tone in 20 ms steps for as long as the stream is live.
/// A real source never runs it.
fn test_tone(clips: dc_clips::Tap) {
    let _ = std::thread::Builder::new()
        .name("dc-clips-test-tone".into())
        .spawn(move || {
            let mut phase = 0.0f32;
            while clips.is_live() {
                let mut samples = Vec::with_capacity(1920);
                for _ in 0..960 {
                    let value = (phase * std::f32::consts::TAU).sin() * 0.2;
                    phase = (phase + 440.0 / 48_000.0).fract();
                    samples.extend_from_slice(&[value, value]);
                }
                clips.push_audio(dc_clips::Track::Application, &samples);
                std::thread::sleep(Duration::from_millis(20));
            }
        });
}

/// A JPEG that fits 512 x 288 the way the official canvas does (`GK`, scaled by the smaller factor), quality 0.92.
pub(crate) fn jpeg_thumbnail(picture: &dc_media::Picture) -> Option<Vec<u8>> {
    use image::{DynamicImage, RgbaImage, codecs::jpeg::JpegEncoder, imageops};
    let rgba = picture.to_rgba()?;
    let image = RgbaImage::from_raw(picture.width, picture.height, rgba)?;
    let scale = (512.0 / f64::from(picture.width)).min(288.0 / f64::from(picture.height));
    let (width, height) = if scale < 1.0 {
        (
            ((f64::from(picture.width) * scale) as u32).max(1),
            ((f64::from(picture.height) * scale) as u32).max(1),
        )
    } else {
        (picture.width, picture.height)
    };
    let image = if (width, height) == (picture.width, picture.height) {
        image
    } else {
        imageops::resize(&image, width, height, imageops::FilterType::Triangle)
    };
    let rgb = DynamicImage::ImageRgba8(image).to_rgb8();
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 92)
        .encode_image(&rgb)
        .ok()?;
    Some(jpeg)
}

/// First preview after the debounce the official client uses; then every five minutes, every minute while paused.
const PREVIEW_FIRST: Duration = Duration::from_millis(500);
const PREVIEW_INTERVAL: Duration = Duration::from_secs(300);
const PREVIEW_PAUSED_INTERVAL: Duration = Duration::from_secs(60);
/// How often the sender's own tile gets a new picture of the test pattern (a real share shows every picture).
const LOCAL_PREVIEW_INTERVAL: Duration = Duration::from_millis(200);
/// A watcher refreshes its sink wants while video stalls or before the server forgets them (Serein: five seconds).
const SINK_WANTS_INTERVAL: Duration = Duration::from_secs(5);
/// The lowest rate a share is steered to (`desktopBitrate.min` of module 731854).
const STREAM_MIN_BITRATE: u32 = screen::BITRATE_MIN;
/// Encoded pictures the sender keeps while its pacer is busy (a keyframe at a reduced rate takes several frame times).
const FRAME_QUEUE: usize = 8;
const AUDIO_QUEUE: usize = 32;
/// Waiting pictures from which the capture is held.
const HOLD_AT: usize = 2;
/// Longest stream audio backlog before the oldest frame goes.
const AUDIO_BACKLOG: usize = 1920 * 6;
/// A soundshare frame's 48 kHz ticks per channel (20 ms).
const SOUNDSHARE_FRAME: u32 = rtp::FRAME_SAMPLES;
/// How far behind the wall clock the soundshare's RTP clock may fall before it moves on: three frames, more than a
/// late tick and the capture's packet size together.
const SOUNDSHARE_DRIFT: u32 = 3 * SOUNDSHARE_FRAME;

/// The soundshare's RTP clock. Counting only the frames sent leaves every frame after a stretch of audio that never
/// went out (a backlog trimmed after a late tick, chunks dropped on a full channel, a capture that stopped and opened
/// again) stamped as older than it is, which a watcher's jitter buffer reads as network delay. RTP timestamps follow
/// the sampling instant (RFC 3550 section 5.1): once the sound is further behind the wall clock than a late tick
/// explains, the clock moves on by the time that passed, in whole frames, and the sender report pairs its wall time
/// with the RTP time of now rather than of the last packet.
#[derive(Debug)]
struct SoundshareClock {
    next: u32,
    /// Time of the first batch and the RTP timestamp at the end of that batch.
    /// Re-basing on each packet would hide consecutive sub-threshold gaps.
    anchor: Option<(Instant, u32)>,
    last_send: Option<Instant>,
    /// For the stream tally: pauses the clock moved on across, and the longest wait between two sends (a burst after
    /// a late tick shows here) since the tally last read them.
    jumps: u32,
    longest_wait: Duration,
}

impl SoundshareClock {
    fn new(start: u32) -> Self {
        Self {
            next: start,
            anchor: None,
            last_send: None,
            jumps: 0,
            longest_wait: Duration::ZERO,
        }
    }

    /// The timestamp of a frame sent at `now` while `waiting` ticks per channel (this frame's included) wait to go:
    /// the frame was captured that long before the newest sound.
    fn stamp(&mut self, now: Instant, waiting: u32) -> u32 {
        if let Some(at) = self.last_send.replace(now) {
            self.longest_wait = self.longest_wait.max(now.saturating_duration_since(at));
        }
        if let Some(newest) = self.now(now) {
            let due = newest.wrapping_sub(waiting);
            let behind = due.wrapping_sub(self.next);
            if behind > SOUNDSHARE_DRIFT && behind < u32::MAX / 2 {
                // Skip only lost audio. A late tick with all its samples queued
                // remains contiguous even when several frames go out together.
                self.next = self
                    .next
                    .wrapping_add(behind / SOUNDSHARE_FRAME * SOUNDSHARE_FRAME);
                self.jumps += 1;
            } else if self.next.wrapping_sub(due) > SOUNDSHARE_DRIFT && behind > u32::MAX / 2 {
                // A faster capture device can get ahead. Move the report clock
                // forward to match the samples, never rewind a packet timestamp.
                self.anchor = Some((now, self.next.wrapping_add(waiting)));
            }
        } else {
            self.anchor = Some((now, self.next.wrapping_add(waiting)));
        }
        let stamp = self.next;
        self.next = self.next.wrapping_add(SOUNDSHARE_FRAME);
        stamp
    }

    /// Pauses moved across and the longest wait between sends, in milliseconds, since the last call.
    fn take_tally(&mut self) -> (u32, u64) {
        let tally = (self.jumps, self.longest_wait.as_millis() as u64);
        self.jumps = 0;
        self.longest_wait = Duration::ZERO;
        tally
    }

    /// The RTP time of `now` for a sender report, once a frame went.
    fn now(&self, now: Instant) -> Option<u32> {
        let (at, end) = self.anchor?;
        Some(end.wrapping_add(ticks(now.saturating_duration_since(at))))
    }
}

/// 48 kHz ticks in `elapsed`.
fn ticks(elapsed: Duration) -> u32 {
    (elapsed.as_micros() * 48 / 1000) as u32
}

/// Outcome of applying a stream `Op 21` (`DavePrepareTransition`) or `Op 22` (`DaveExecuteTransition`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StreamTransitionEffect {
    send_ready: bool,
    force_keyframe: bool,
    send_pli: bool,
    reset_invalid: bool,
    executed_ok: bool,
}

/// One-shot Stage v0 -> v1 encryption switch for a Go Live stream connection.
/// Fires at most once, only when `dave.protocol()` transitions from 0 to 1.
/// Ordinary encrypted streams (protocol 1 from the start) never trip it.
#[derive(Default)]
struct StreamStageSwitch {
    was_unencrypted: bool,
}

struct StreamSwitchMedia<'a> {
    sender: &'a mut Option<VideoSender>,
    frames: &'a mut mpsc::Receiver<CapturedFrame>,
    awaiting_keyframe: &'a mut bool,
    sent_keyframe: &'a mut bool,
    live_announced: &'a mut bool,
    pending_audio: &'a mut VecDeque<f32>,
    sound: &'a mut mpsc::Receiver<AudioChunk>,
    playout: Option<&'a CallPlayout>,
    was_watch_active: &'a mut bool,
    stream_gen: u64,
    owner: u64,
    mixer: &'a mut Mixer,
    hub: &'a VideoHub,
    audio_clock: &'a mut clock::FrameClock,
    receivers: &'a mut Receivers,
    decoders: &'a mut Decoders,
}

impl StreamStageSwitch {
    fn note_unencrypted(&mut self, dave: &Dave) {
        if dave.unencrypted() {
            self.was_unencrypted = true;
        }
    }

    /// Runs the full encryption switch once when `dave` moves from version 0 to version 1.
    /// Returns `true` if the switch ran; ordinary v1 connections always return `false`.
    fn finish(&mut self, dave: &Dave, media: &mut StreamSwitchMedia<'_>) -> bool {
        if dave.unencrypted() {
            self.was_unencrypted = true;
            return false;
        }
        if !self.was_unencrypted {
            return false;
        }
        self.was_unencrypted = false;
        if let Some(sender) = media.sender.as_mut() {
            sender.clear();
        }
        while media.frames.try_recv().is_ok() {}
        *media.awaiting_keyframe = true;
        *media.sent_keyframe = false;
        *media.live_announced = false;
        media.pending_audio.clear();
        while media.sound.try_recv().is_ok() {}
        if let Some(p) = media.playout {
            let _ = p.clear_stream_for_switch(media.stream_gen, media.owner);
            *media.was_watch_active = false;
        } else {
            media.mixer.clear();
            media.hub.clear_stream_audio_of(media.owner);
            media.audio_clock.reset();
        }
        media.decoders.clear();
        media.receivers.reset_buffers();
        true
    }
}

struct WatchAudio<'a> {
    playout: Option<&'a CallPlayout>,
    was_active: &'a mut bool,
    stream_gen: u64,
    owner: u64,
    mixer: &'a mut Mixer,
    hub: &'a VideoHub,
    audio_queue: u64,
    audio_clock: &'a mut clock::FrameClock,
}

/// Steps watched stream audio on one 20 ms tick for both `CallPlayout` and headless `Mixer`.
/// Gated on `dave.media_ready() && transport_ready`, matching call audio and module 510098
/// so unencrypted Stage audio keeps playing between preparing and running an upgrade.
fn tick_watch_audio(dave: &Dave, transport_ready: bool, audio: &mut WatchAudio<'_>, now: Instant) {
    let enabled = dave.media_ready() && transport_ready;
    if enabled {
        if audio.playout.is_some() {
            *audio.was_active = true;
        } else {
            // One frame per 20 ms of real time: fallback path when no CallPlayout is attached.
            for _ in 0..audio.audio_clock.due(now.into_std()) {
                if let Some(frame) = audio.mixer.pop_stereo() {
                    audio.hub.push_stream_audio(audio.owner, audio.audio_queue, frame);
                }
            }
        }
    } else if let Some(p) = audio.playout {
        if *audio.was_active {
            let _ = p.clear_stream_for(audio.stream_gen, audio.owner);
            *audio.was_active = false;
        }
    } else {
        audio.mixer.clear();
        audio.hub.clear_stream_audio_of(audio.owner);
        audio.audio_clock.reset();
    }
}

struct StreamTransitionState<'a> {
    resuming: bool,
    deadline: &'a mut Option<Instant>,
    now: Instant,
}

fn apply_stream_prepare_transition(
    stage_switch: &mut StreamStageSwitch,
    dave: &mut Dave,
    id: u16,
    state: StreamTransitionState<'_>,
    media: &mut StreamSwitchMedia<'_>,
) -> Result<StreamTransitionEffect, &'static str> {
    let mut effect = StreamTransitionEffect::default();
    match dave.prepare_transition(id)? {
        PrepareOutcome::SendReady => {
            state
                .deadline
                .get_or_insert_with(|| state.now + RENEGOTIATION);
            effect.send_ready = true;
        }
        PrepareOutcome::Immediate => {
            if !state.resuming {
                *state.deadline = None;
            }
        }
        PrepareOutcome::PendingGroup => {
            state
                .deadline
                .get_or_insert_with(|| state.now + RENEGOTIATION);
        }
    }
    if stage_switch.finish(dave, media) && dave.media_secure() {
        effect.force_keyframe = true;
        effect.send_pli = true;
    }
    Ok(effect)
}

fn apply_stream_execute_transition(
    stage_switch: &mut StreamStageSwitch,
    dave: &mut Dave,
    id: u16,
    state: StreamTransitionState<'_>,
    media: &mut StreamSwitchMedia<'_>,
) -> Result<StreamTransitionEffect, &'static str> {
    let mut effect = StreamTransitionEffect::default();
    match dave.execute(id) {
        Ok(true) => {
            effect.executed_ok = true;
            if dave.settled() && !state.resuming {
                *state.deadline = None;
            } else if !dave.settled() && !dave.waiting {
                state
                    .deadline
                    .get_or_insert_with(|| state.now + RENEGOTIATION);
            }
            if stage_switch.finish(dave, media) && dave.media_secure() {
                effect.force_keyframe = true;
                effect.send_pli = true;
            }
        }
        Ok(false) => {
            effect.executed_ok = true;
        }
        Err(_) => {
            dave.reset()?;
            *state.deadline = Some(state.now + RENEGOTIATION);
            effect.reset_invalid = true;
            let _ = stage_switch.finish(dave, media);
        }
    }
    Ok(effect)
}

fn apply_stream_prepare_epoch(
    stage_switch: &mut StreamStageSwitch,
    dave: &mut Dave,
    deadline: &mut Option<Instant>,
    now: Instant,
    media: &mut StreamSwitchMedia<'_>,
) -> Result<bool, &'static str> {
    dave.reinitialize()?;
    if dave.alone() {
        dave.require_encrypted();
    }
    *deadline = Some(now + RENEGOTIATION);
    Ok(stage_switch.finish(dave, media))
}

/// Clears `deadline` whenever stream DAVE negotiation is settled or waiting alone and no Resume is
/// under way. Keeps `deadline` armed during a Stage v0 -> v1 upgrade, after an ignored commit with
/// no Welcome, while a prepared transition awaits execution, or while a Resume is unanswered.
fn update_stream_negotiation_state(
    dave: &Dave,
    transport_ready: bool,
    resuming: bool,
    deadline: &mut Option<Instant>,
) {
    let settled = dave.settled() && transport_ready;
    let waiting = dave.waiting && transport_ready;
    if (settled || waiting) && !resuming {
        *deadline = None;
    }
}

/// Drops a watched stream's audio queue, playout slot, and stream telemetry when its connection ends.
pub(crate) struct ForgetAudio {
    hub: VideoHub,
    playout: Option<Arc<CallPlayout>>,
    owner: u64,
    audio_queue: u64,
    stream_gen: u64,
    stream_key: String,
}

impl ForgetAudio {
    pub(crate) fn enter(hub: VideoHub, owner: u64, stream_key: String) -> Self {
        let (audio_queue, playout, stream_gen) = hub.begin_stream_session(owner);
        Self {
            hub,
            playout,
            owner,
            audio_queue,
            stream_gen,
            stream_key,
        }
    }

    pub(crate) fn playout(&self) -> Option<Arc<CallPlayout>> {
        self.playout.clone()
    }

    pub(crate) fn audio_queue(&self) -> u64 {
        self.audio_queue
    }

    pub(crate) fn stream_gen(&self) -> u64 {
        self.stream_gen
    }
}

impl Drop for ForgetAudio {
    fn drop(&mut self) {
        // A replacement connection that already began owns the queue, the playout slot and the telemetry.
        let removed_audio = self.hub.forget_stream_audio(self.owner, self.audio_queue);
        if let Some(playout) = &self.playout {
            let _ = playout.end_stream_session(self.owner, self.stream_gen);
        }
        if removed_audio {
            self.hub.stream_stats().remove(&self.stream_key);
        }
    }
}

/// Applies or clears Windows qWAVE `QosFlow::voice` on the Go Live UDP socket to match `wanted`.
fn sync_stream_qos(
    udp: Option<&UdpSocket>,
    qos_flow: &mut Option<dc_winaudio::QosFlow>,
    qos_wanted: &mut Option<bool>,
    wanted: bool,
) {
    if *qos_wanted == Some(wanted) {
        return;
    }
    let Some(socket) = udp else {
        return;
    };
    *qos_wanted = Some(wanted);
    match dc_winaudio::qos::plan(wanted, qos_flow.is_some()) {
        dc_winaudio::Plan::Add => {
            #[cfg(windows)]
            {
                use std::os::windows::io::AsRawSocket;
                match dc_winaudio::QosFlow::voice(socket.as_raw_socket()) {
                    Ok(flow) => {
                        debug!("stream packets marked as high priority");
                        *qos_flow = Some(flow);
                    }
                    Err(error) => warn!("stream packet priority not set: {error}"),
                }
            }
            #[cfg(not(windows))]
            let _ = socket;
        }
        dc_winaudio::Plan::Remove => {
            *qos_flow = None;
            debug!("stream packets back to normal priority");
        }
        dc_winaudio::Plan::Keep => {}
    }
}

/// The longest a stream's start waits for [`dc_media::check_hardware_encoders`].
const ENCODER_CHECK: Duration = Duration::from_secs(2);

/// Starts the capture of `source` off the async threads, encoding as `codec` from `bitrate` (its own start rate when
/// `None`). The guard holds the clip buffer's tap of an H.264 stream.
fn spawn_capture(
    source: StreamSource,
    codec: VideoCodec,
    bitrate: Option<u32>,
    frames: &mpsc::Sender<CapturedFrame>,
    audio: &mpsc::Sender<AudioChunk>,
    dropped: &Arc<AtomicBool>,
    session: &str,
    #[cfg(target_os = "macos")] events: mpsc::UnboundedSender<StreamEvent>,
) -> (
    tokio::task::JoinHandle<Result<Capture, &'static str>>,
    Option<dc_clips::TapGuard>,
) {
    let (frames, audio, dropped) = (frames.clone(), audio.clone(), dropped.clone());
    let tap = (codec == VideoCodec::H264).then(|| dc_clips::recorder().attach_stream());
    let guard = tap.clone().map(dc_clips::TapGuard);
    #[cfg(feature = "sim")]
    let simulated = crate::sim::active().then(|| crate::sim::plan(session));
    #[cfg(not(feature = "sim"))]
    let _ = session;
    debug!(
        source = source.kind_label(),
        codec = codec.wire_name(),
        "stream capture starting"
    );
    let task = tokio::task::spawn_blocking(move || {
        #[cfg(feature = "sim")]
        if let Some(plan) = simulated {
            return start_simulated_capture(plan, source, frames, audio, dropped);
        }
        start_capture(
            source,
            codec,
            bitrate,
            frames,
            audio,
            tap,
            dropped,
            #[cfg(target_os = "macos")]
            &events,
        )
    });
    (task, guard)
}

pub(crate) async fn run(
    join: StreamJoin,
    mut source: Option<StreamSource>,
    mut controls: watch::Receiver<StreamControlState>,
    hub: VideoHub,
    events: mpsc::UnboundedSender<StreamEvent>,
    audio: ForgetAudio,
) -> Result<DisconnectReason, &'static str> {
    #[cfg(feature = "sim")]
    let _live = crate::sim::Live::stream();
    let playout = audio.playout();
    let audio_queue = audio.audio_queue();
    let stream_gen = audio.stream_gen();
    // However this connection ends, the audio that waited for the call and telemetry go with it.
    let _audio = audio;
    let url = signal::endpoint_url(&join.endpoint)?;
    let own = join.user_id;
    let stage = join.stage;
    let owner = join.key.owner();
    let stream_key_str = join.key.to_string();
    let sending = join.role == Role::Send;
    if sending && source.is_none() {
        return Err(NO_SOURCE);
    }
    if controls.borrow_and_update().stop {
        return Ok(DisconnectReason::Requested);
    }
    let token = Zeroizing::new(join.token.clone());
    let session_id = Zeroizing::new(join.session_id.clone());
    let ids = || signal::Ids {
        server_id: join.server_id,
        channel_id: join.channel_id,
        user_id: own,
        session_id: &session_id,
        token: &token,
    };
    let started_at = Instant::now();
    let hardware = !matches!(source, Some(StreamSource::Synthetic { .. }));
    let mut overrides = source_overrides(source.as_ref());
    // Encoded pictures waiting for the pacer. From `HOLD_AT` waiting the capture skips pictures before encoding them;
    // only a full queue drops an encoded one, and that costs a keyframe.
    let (mut frame_send, mut frames) = mpsc::channel::<CapturedFrame>(FRAME_QUEUE);
    let mut dropped = Arc::new(AtomicBool::new(false));
    let (mut audio_send, mut sound) = mpsc::channel::<AudioChunk>(AUDIO_QUEUE);
    // The encoder check, the capture and its encoder take about as long to start as the connection: all start now.
    // Nothing the capture makes leaves before the connection is secure.
    let prepare = async {
        let mut checked = true;
        if sending && hardware {
            // Offering a codec whose encoder does not open costs the stream seconds: the server picks it first.
            let check = tokio::task::spawn_blocking(dc_media::check_hardware_encoders);
            checked = timeout(ENCODER_CHECK, check).await.is_ok();
        }
        let mut codecs = CodecTable::build(
            dc_media::video_capabilities(),
            signal::disabled_encode_codecs(),
            hardware,
        );
        if !checked {
            warn!("the video encoders took too long to check; this stream goes out as H.264");
            codecs.disable_encode(VideoCodec::H265);
            codecs.disable_encode(VideoCodec::Av1);
        }
        let codec = codecs.preferred_encode_codec();
        let capture = source.clone().filter(|_| sending).map(|source| {
            spawn_capture(
                source,
                codec,
                None,
                &frame_send,
                &audio_send,
                &dropped,
                &join.session_id,
                #[cfg(target_os = "macos")]
                events.clone(),
            )
        });
        (codecs, codec, capture)
    };
    let (opened, (mut codecs, mut active_outbound_codec, first_capture)) =
        tokio::join!(open_with_stages("stream", &url), prepare);
    let opened = opened?;
    // The clip buffer's tap while this sender runs; dropping it, on any exit, frees the buffer.
    let (mut capture_task, mut _clip_guard) = match first_capture {
        Some((task, guard)) => (Some(task), guard),
        None => (None, None),
    };
    let mut ws: Option<Socket> = Some(opened.ws);
    let mut ws_resume_task: Option<tokio::task::JoinHandle<Result<OpenedSocket, &'static str>>> =
        None;
    let mut ws_resume_at: Option<Instant> = None;
    let mut last_healthy_at = Instant::now();
    let mut diag_host = opened.host;
    let mut diag_port = opened.port;
    let mut tls_version = opened.tls_version;
    let mut connect_started = opened.opened_at;
    text(
        ws.as_mut().expect("opened socket"),
        signal::identify(&ids(), Context::Stream),
    )
    .await?;

    let mut dave = Dave::new(own, join.channel_id)?.with_stage(stage);
    let mut mode: Option<Mode> = None;
    let mut transport: Option<Transport> = None;
    let mut secured_at: Option<Instant> = None;
    let mut udp: Option<UdpSocket> = None;
    // Dropped before `udp` so `QOSRemoveSocketFromFlow` sees a still-open socket handle.
    let mut qos_flow: Option<dc_winaudio::QosFlow> = None;
    let mut qos_wanted: Option<bool> = None;
    let mut udp_peer: Option<SocketAddr> = None;
    let mut udp_failures = UdpFailures::default();
    let mut next_udp_ping = Instant::now();
    let mut udp_ping = crate::udp_ping::UdpPing::default();
    let mut discovering = false;
    let mut discovery_started = Instant::now();
    let mut discovery_retry_at = Instant::now();
    let mut discovery_deadline = Instant::now();
    let mut routing_time_ms: Option<u64> = None;
    let mut ssrc = 0u32;
    let mut video_ssrc = 0u32;
    let mut rtx_ssrc = 0u32;
    let mut media_session_id: Option<String> = None;
    let mut seq_ack: i64 = -1;
    let mut server_version = 0u64;
    let mut heartbeat_ms: Option<u64> = None;
    let mut heartbeat_at = Instant::now();
    let mut heartbeat_sent = Instant::now();
    let mut ping_ms: Option<u64> = None;
    let mut hello_deadline = Instant::now() + HELLO_TIMEOUT;
    let mut awaiting_ack = None;
    let mut heartbeat_nonce = 0u64;
    // One `RTCConnection` per stream connection: its `rtc_connection_id` for op 1.
    let rtc_connection_id = crate::rtc_connection_id();
    let mut reconnect: Option<&'static str> = None;
    let mut deadline = Some(Instant::now() + NEGOTIATION);
    let mut resuming = false;
    let mut resume_attempts = 0u8;
    let mut connected = false;
    let mut signal_window = Instant::now();
    let mut signal_count = 0u16;
    let mut packet = [0u8; rtp::MAX_PACKET + 1];
    let mut ticks = clock::ticks()?;
    // The pacer wakes on a high-resolution clock: tokio's timer would round each wait up to the system tick.
    let (pacer_clock, mut pacer_wakes) = clock::PacerClock::start()?;
    let mut clients = std::collections::BTreeSet::new();

    // Sender state.
    let mut capture: Option<Capture> = None;
    let mut capture_epoch = 0;
    let mut capture_stop: Option<CaptureStop> = None;
    // The capture that just became ready has not been told the stream's codec yet.
    let mut codec_unsynced = false;
    // Pictures may leave: the connection is secure and the source announced.
    let mut media_open = false;
    // When a keyframe was last asked for the clip buffer's cut points.
    let mut clip_keyframe_asked: Option<Instant> = None;
    // One picture in this many the capture drops for the sender's congestion window.
    let mut cwnd_drop: Option<u32> = None;
    let mut sender: Option<VideoSender> = None;
    // The server's keyframe interval (op 4 or 14) or plugin override, applied to the sender when it starts.
    let mut keyframe_interval = overrides.keyframe_interval_ms.unwrap_or(0);
    let mut announced = false;
    let mut announce_update_pending = false;
    let mut last_reconfigure_seq = 0u64;
    let mut pending_capture_bitrate: Option<u32> = None;
    let mut awaiting_keyframe = true;
    let mut live_announced = false;
    let mut sent_keyframe = false;
    let mut pending_audio: VecDeque<f32> = VecDeque::new();
    let mut audio_encoder = match sending {
        true => {
            // Soundshare: at least 128 kb/s (`handleSoundshare`, module 31595) with in-band FEC (`fec: true` in the
            // same module's transport options), full complexity, stereo music.
            let fail = |_| "Stream audio encoder configuration failed";
            let mut encoder =
                Encoder::new(48_000, Channels::Stereo, Application::Audio).map_err(fail)?;
            encoder.set_bitrate(Bitrate::Bits(128_000)).map_err(fail)?;
            encoder.set_complexity(10).map_err(fail)?;
            encoder.set_inband_fec(true).map_err(fail)?;
            encoder.set_packet_loss_perc(10).map_err(fail)?;
            Some(encoder)
        }
        false => None,
    };
    let mut audio_sequence: u16 = rand::random();
    let mut audio_clock_out = SoundshareClock::new(rand::random());
    // The loudest soundshare sample sent since the tally last read it: a capture that runs but hears nothing shows 0.
    let mut soundshare_peak = 0.0f32;
    let mut audio_speaking = false;
    let mut encoded = [0u8; 1275];
    let mut preview_at = Instant::now() + PREVIEW_FIRST;
    let mut previewed = false;
    // The sender's own tile: the capture's newest picture, handed to the sink a few times a second. The preview upload
    // reads the same picture, because taking a preview from the capture consumes it.
    let mut local_preview_at = Instant::now();
    let mut last_preview: Option<dc_media::Picture> = None;
    // Whether the capture hands its pictures to the owner's tile itself.
    let mut shown_locally = false;
    let mut last_local_preview = controls.borrow().local_preview;

    // Watcher state.
    let mut receivers = Receivers::with_codecs(codecs.clone());
    let mut decoders = Decoders::new(hub.clone(), VideoSource::Stream);
    // The owner's soundshare is stereo; fallback headless mixer used when no CallPlayout is attached.
    let mut mixer = Mixer::stereo();
    let mut audio_clock = clock::FrameClock::default();
    let mut stream_audio_ssrc: Option<u32> = None;
    let mut was_watch_active = false;
    let mut stage_switch = StreamStageSwitch::default();
    let mut sink_wants_at = Instant::now();
    let mut tally = [0u32; 4];
    let mut tally_at = Instant::now() + Duration::from_secs(5);
    let mut last_received = receive::ReceiveTally::default();
    // The sending side's keyframe bookkeeping for the log; see `SendWatch`.
    let mut send_watch = SendWatch::default();
    let mut last_keyframes = crate::video::sender::KeyframeTally::default();
    let mut last_tally_at = Instant::now();
    let mut stats_at = Instant::now() + Duration::from_millis(250);
    let mut fps_at = Instant::now() + Duration::from_secs(1);
    let mut last_fps_at = Instant::now();
    let mut prev_encoded_frames = 0u64;
    let mut encoded_fps = 0u32;
    let mut delivered_offset = 0u64;
    let mut remote_wants = RemoteWantsTracker::default();
    let mut prev_decoded_frames = 0u64;
    let mut decoded_fps = 0u32;
    let mut outbound_audio_packets = 0u64;
    let mut outbound_audio_bytes = 0u64;
    let mut outbound_audio_frames = 0u64;
    let mut inbound_packets = 0u64;
    let mut inbound_bytes = 0u64;
    let mut stream_audio_packets = 0u64;
    let mut stream_audio_bytes = 0u64;
    let mut decryption_failures = 0u64;
    let mut outbound_watch = crate::outbound_watch::OutboundWatch::default();
    let mut keepalive_echoes = 0u64;
    let mut video_packets_lost = 0u64;
    let mut outbound_loss_rate: Option<f32> = None;
    let mut loss_tracker = crate::outbound_loss::OutboundLossTracker::default();
    let mut last_audio_timestamp = 0u32;
    let mut last_sr_audio_packets = 0u64;
    let mut last_sr_video_packets = 0u64;
    let mut next_sr_at = Instant::now() + Duration::from_secs(2);
    let mut sent_dims = source.as_ref().map(|s| {
        let l = s.limits();
        (l.width, l.height)
    });

    loop {
        if let Some(capture) = &capture
            && sync_capture_epoch(&mut capture_epoch, capture.frame_epoch(), sender.as_mut())
        {
            awaiting_keyframe = true;
            sent_keyframe = false;
            last_preview = None;
            preview_at = Instant::now();
            capture.force_keyframe();
        }
        if let Some(reason) = reconnect.take() {
            ws = None;
            if let Some(task) = ws_resume_task.take() {
                task.abort();
            }
            if transport.is_none() || resume_attempts >= MAX_RESUMES {
                return Err(reason);
            }
            let delay = ws_resume_backoff(resume_attempts);
            resume_attempts += 1;
            debug!(
                attempt = resume_attempts,
                delay_ms = delay.as_millis() as u64,
                "stream socket lost; scheduling in-place resume while keeping media alive"
            );
            resuming = true;
            ws_resume_at = Some(Instant::now() + delay);
            deadline = Some(Instant::now() + RENEGOTIATION + delay);
            heartbeat_ms = None;
            awaiting_ack = None;
        }
        pacer_clock.set(
            sender
                .as_ref()
                .and_then(VideoSender::deadline)
                .map(Instant::into_std),
        );
        tokio::select! {
            changed = controls.changed() => {
                if changed.is_err() || controls.borrow().stop {
                    if let Some(task) = ws_resume_task.take() {
                        task.abort();
                    }
                    // Release capture hardware before waiting on the WebSocket close handshake so
                    // a STREAM_SERVER_UPDATE replacement connection can reopen the device promptly.
                    drop(capture.take());
                    if let Some(task) = capture_task.take() {
                        task.abort();
                    }
                    if announced && sending && let Some(sock) = ws.as_mut() {
                        let _ = text(sock, signal::video(ssrc, None)).await;
                    }
                    log_ws_close("stream", &diag_host, diag_port, connect_started.elapsed().as_millis() as u64, 1000, 0);
                    if let Some(sock) = ws.as_mut() {
                        let _ = timeout(Duration::from_secs(1), sock.close(None)).await;
                    }
                    return Ok(DisconnectReason::Requested);
                }
            },
            resumed = async {
                match ws_resume_task.as_mut() {
                    Some(task) => task.await,
                    None => std::future::pending().await,
                }
            } => {
                ws_resume_task = None;
                match resumed {
                    Ok(Ok(mut reopened)) => {
                        if last_healthy_at.elapsed() > RESUME_WINDOW {
                            let mut gone = Some(reopened.ws);
                            return Ok(refuse(&mut gone, close::UNRESUMABLE, "resume window").await);
                        }
                        // `_handleResuming` runs `fastUdpReconnect` on every resume.
                        if let Some(peer) = udp_peer
                            && let Some(fresh_udp) = rebind_udp(peer).await
                        {
                            debug!("stream fast UDP reconnect refreshed local socket");
                            qos_flow = None;
                            qos_wanted = None;
                            udp = Some(fresh_udp);
                            sync_stream_qos(
                                udp.as_ref(),
                                &mut qos_flow,
                                &mut qos_wanted,
                                crate::prefs().qos(),
                            );
                            udp_failures.reset();
                        }
                        if text(&mut reopened.ws, signal::resume(&ids(), seq_ack)).await.is_ok() {
                            last_healthy_at = Instant::now();
                            diag_host = reopened.host;
                            diag_port = reopened.port;
                            tls_version = reopened.tls_version;
                            connect_started = reopened.opened_at;
                            ws = Some(reopened.ws);
                            heartbeat_at = Instant::now();
                            hello_deadline = Instant::now() + HELLO_TIMEOUT;
                            deadline = Some(Instant::now() + RENEGOTIATION);
                        } else {
                            reconnect = Some("Stream resume failed");
                        }
                    }
                    _ => {
                        reconnect = Some("Stream resume failed");
                    }
                }
            },
            wake = pacer_wakes.recv() => {
                if wake.is_none() {
                    return Err(PACER_STOPPED);
                }
                if let (Some(sender), Some(crypto), Some(socket)) = (sender.as_mut(), transport.as_mut(), udp.as_ref()) {
                    let was_empty = sender.idle();
                    let _ = sender.flush(Instant::now(), crypto, |data| {
                        if capture.as_ref().is_some_and(|capture| capture.frame_epoch() != capture_epoch) {
                            return Err("Screen capture visibility changed");
                        }
                        udp_failures.send_best_effort(socket, data);
                        Ok::<(), &'static str>(())
                    });
                    if !was_empty && sender.idle() && sent_keyframe {
                        awaiting_keyframe = false;
                        if !live_announced {
                            live_announced = true;
                            debug!(
                                after_ms = started_at.elapsed().as_millis() as u64,
                                "stream live: its first keyframe left"
                            );
                            let _ = events.send(StreamEvent::Live { privacy_code: dave.session.voice_privacy_code().map(str::to_owned) });
                        }
                    }
                }
            },
            frame = frames.recv(), if sender.as_ref().is_some_and(|sender| sender.accepts(Instant::now())) => {
                let Some(CapturedFrame { epoch, frame }) = frame else { return Err(SCREEN_CAPTURE_ENDED) };
                if let Some(capture) = &capture {
                    capture.hold(!overrides.prevent_frame_drop && frames.len() >= HOLD_AT);
                    let current = capture.frame_epoch();
                    if epoch != current || epoch != capture_epoch {
                        if epoch == current {
                            // This is from the new epoch, before the pacer could reset. Replace it with a keyframe.
                            capture.force_keyframe();
                        }
                        continue;
                    }
                }
                let secure = announced && dave.media_secure() && transport.is_some() && !discovering && !controls.borrow().paused;
                send_watch.pictures += 1;
                if !secure {
                    let was_awaiting = awaiting_keyframe;
                    awaiting_keyframe = true;
                    sent_keyframe = false;
                    send_watch.dropped_unsecure += 1;
                    if !was_awaiting
                        && let Some(capture) = &capture
                    {
                        send_watch.forced(Force::Unsecure);
                        capture.force_keyframe();
                    }
                    continue;
                }
                if awaiting_keyframe && !frame.keyframe && !sent_keyframe {
                    send_watch.dropped_awaiting += 1;
                    if let Some(capture) = &capture {
                        send_watch.forced(Force::Awaiting);
                        capture.force_keyframe();
                    }
                    continue;
                }
                if let Some(sender) = sender.as_mut() {
                    match sender.offer(&frame, &mut dave, Instant::now()) {
                        Ok(true) => sent_keyframe |= frame.keyframe,
                        Ok(false) => {
                            // The pacer's memory bound refused it: the chain is broken until a keyframe.
                            debug!("stream picture refused by the pacer; asking for a keyframe");
                            send_watch.pacer_refused += 1;
                            awaiting_keyframe = true;
                            sent_keyframe = false;
                            if let Some(capture) = &capture {
                                send_watch.forced(Force::PacerRefused);
                                capture.force_keyframe();
                            }
                        }
                        Err(error) => {
                            // A bad picture costs that picture, not the stream.
                            debug!(error, "stream picture dropped");
                            send_watch.picture_errors += 1;
                            sent_keyframe = false;
                            if let Some(capture) = &capture {
                                send_watch.forced(Force::PictureError);
                                capture.force_keyframe();
                            }
                        }
                    }
                }
            },
            tick = ticks.recv() => {
                if tick.is_none() {
                    return Err(MEDIA_CLOCK_STOPPED);
                }
                let now = Instant::now();
                if ws.is_none()
                    && ws_resume_task.is_none()
                    && ws_resume_at.is_some_and(|at| now >= at)
                {
                    ws_resume_at = None;
                    let url_clone = url.clone();
                    ws_resume_task = Some(tokio::spawn(async move {
                        open_with_stages("stream", &url_clone).await
                    }));
                }
                if deadline.is_some_and(|d| now >= d) {
                    if resuming && transport.is_some() && resume_attempts < MAX_RESUMES {
                        reconnect = Some("Stream resume acknowledgement timed out");
                        continue;
                    }
                    return Err(if heartbeat_ms.is_none() {
                        "Stream voice Hello timed out"
                    } else if transport.is_none() {
                        "Stream voice negotiation timed out"
                    } else {
                        "Stream DAVE negotiation timed out"
                    });
                }
                if ws.is_some() && heartbeat_ms.is_none() && now >= hello_deadline {
                    if transport.is_none() {
                        return Err("Stream voice Hello timed out");
                    }
                    reconnect = Some("Stream voice Hello timed out");
                    continue;
                }
                if discovering {
                    if now >= discovery_deadline {
                        log_ws_stage_err(
                            "stream",
                            "udp_discovery",
                            &diag_host,
                            diag_port,
                            discovery_started.elapsed().as_millis() as u64,
                            "timed_out",
                        );
                        return Err("Stream voice UDP discovery timed out");
                    }
                    if now >= discovery_retry_at && let Some(socket) = &udp {
                        udp_failures.send_best_effort(socket, &rtp::discovery_request(ssrc));
                        discovery_retry_at =
                            now + discovery_retry(now.saturating_duration_since(discovery_started));
                    }
                }
                if !discovering && now >= next_udp_ping && let Some(socket) = &udp {
                    udp_failures.send_best_effort(socket, &udp_ping.keepalive(Instant::now()));
                    next_udp_ping = now + UDP_KEEPALIVE;
                }
                // Quality of Service follows the setting while the stream runs.
                sync_stream_qos(
                    udp.as_ref(),
                    &mut qos_flow,
                    &mut qos_wanted,
                    crate::prefs().qos(),
                );
                if ws.is_some() && let Some(interval) = heartbeat_ms && now >= heartbeat_at {
                    // One unacknowledged heartbeat by the next tick is a dead socket (`handleHeartbeatTimeout`).
                    if awaiting_ack.is_some() {
                        reconnect = Some("Stream voice heartbeat was not acknowledged");
                        continue;
                    }
                    heartbeat_nonce = heartbeat_nonce.wrapping_add(1);
                    heartbeat_sent = Instant::now();
                    text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::heartbeat(heartbeat_nonce, seq_ack, server_version)).await?;
                    awaiting_ack = Some(heartbeat_nonce);
                    heartbeat_at = now + Duration::from_millis(interval);
                }
                if secured_at.is_some_and(|at| now >= at + PEER_GRACE) && !discovering && !resuming && dave.should_wait_for_peer() {
                    dave.enter_sole_member_waiting()?;
                    let mut media = StreamSwitchMedia {
                        sender: &mut sender,
                        frames: &mut frames,
                        awaiting_keyframe: &mut awaiting_keyframe,
                        sent_keyframe: &mut sent_keyframe,
                        live_announced: &mut live_announced,
                        pending_audio: &mut pending_audio,
                        sound: &mut sound,
                        playout: playout.as_deref(),
                        was_watch_active: &mut was_watch_active,
                        stream_gen,
                        owner,
                        mixer: &mut mixer,
                        hub: &hub,
                        audio_clock: &mut audio_clock,
                        receivers: &mut receivers,
                        decoders: &mut decoders,
                    };
                    let _ = stage_switch.finish(&dave, &mut media);
                }
                // Media (UDP + DAVE) stays live while the control WebSocket resumes in the background (`921747.js`).
                let transport_ready = transport.is_some() && !discovering;
                let enabled = dave.media_ready() && transport_ready;
                let waiting = dave.waiting && transport_ready;
                update_stream_negotiation_state(
                    &dave,
                    transport_ready,
                    resuming,
                    &mut deadline,
                );
                if (enabled || waiting) && !connected {
                    connected = true;
                    let _ = events.send(StreamEvent::Connected);
                }
                let secure = enabled && dave.media_secure();

                if sending {
                    if capture_task.as_ref().is_some_and(|task| task.is_finished()) {
                        let task = capture_task.take().ok_or("Capture task missing")?;
                        let started = task.await.map_err(|error| {
                            warn!(panicked = error.is_panic(), "stream capture task failed");
                            SCREEN_CAPTURE_FAILED
                        })??;
                        #[cfg(target_os = "macos")]
                        if matches!(started, Capture::Screen(_)) && started.soundshare_failed() {
                            let _ = events.send(StreamEvent::ScreenAudioUnavailable);
                        }
                        if let Some(source) = source.as_ref() {
                            let limits = started.effective_limits(source);
                            sent_dims = Some((limits.width, limits.height));
                        }
                        codec_unsynced = true;
                        shown_locally = started.show_locally(hub.clone(), owner);
                        last_local_preview = controls.borrow().local_preview;
                        started.set_local_preview_enabled(last_local_preview);
                        debug!(
                            shown_locally,
                            local_preview = last_local_preview,
                            has_video_sink = hub.has_sink(),
                            "stream capture ready"
                        );
                        capture = Some(started);
                    }
                    if let Some(stop) = &mut capture_stop && stop.finished(now)? {
                        capture_stop = None;
                    }
                    // Keep just the latest settings while the old capture drains. Replace
                    // the queues immediately so no old picture or audio reaches the new source.
                    if capture_task.is_none()
                        && let Some((seq, new_source)) = controls.borrow().reconfigure.clone()
                        && seq != last_reconfigure_seq
                    {
                        last_reconfigure_seq = seq;
                        let audio_muted = match &new_source {
                            StreamSource::Screen(s) => !s.audio,
                            StreamSource::Device(d) => !d.sound,
                            StreamSource::Synthetic { .. } => false,
                        };
                        let limits = new_source.limits();
                        source = Some(new_source);
                        overrides = source_overrides(source.as_ref());
                        if let Some(interval) = overrides.keyframe_interval_ms {
                            keyframe_interval = interval;
                        }
                        sent_dims = Some((limits.width, limits.height));
                        if let Some(old) = capture.take() {
                            delivered_offset = delivered_offset.saturating_add(old.delivered());
                            old.set_local_preview_enabled(false);
                            capture_stop = Some(CaptureStop::start(move || old.stop_for_replacement())?);
                        }
                        _clip_guard = None;
                        shown_locally = false;
                        last_preview = None;
                        (frame_send, frames) = mpsc::channel(FRAME_QUEUE);
                        (audio_send, sound) = mpsc::channel(AUDIO_QUEUE);
                        dropped = Arc::new(AtomicBool::new(false));
                        pending_audio.clear();
                        if audio_muted && audio_speaking {
                            if !resuming && ws.is_some() {
                                text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::speaking_flags(0, ssrc)).await?;
                            }
                            audio_speaking = false;
                        }
                        if announced && let Some(sender) = sender.as_mut() {
                            let min_bitrate = overrides
                                .min_bitrate
                                .unwrap_or(STREAM_MIN_BITRATE)
                                .clamp(screen::BITRATE_OVERRIDE_MIN, screen::BITRATE_OVERRIDE_MAX)
                                .min(limits.bitrate);
                            let keep_bitrate = sender.reconfigure_limits(
                                min_bitrate,
                                limits.bitrate,
                                limits.framerate,
                                now,
                            );
                            sender.set_keyframe_interval(keyframe_interval);
                            pending_capture_bitrate = Some(keep_bitrate);
                            awaiting_keyframe = true;
                            sent_keyframe = false;
                            clip_keyframe_asked = None;
                            cwnd_drop = None;
                            announce_update_pending = true;
                        }
                        debug!(
                            width = limits.width,
                            height = limits.height,
                            fps = limits.framerate,
                            bitrate = limits.bitrate,
                            keep_bitrate = ?pending_capture_bitrate,
                            "stream source reconfigured in place"
                        );
                    }
                    if capture_stop.is_none() && announce_update_pending && announced && ws.is_some() && !discovering && !resuming && let (Some(source), Some(cap)) = (source.as_ref(), capture.as_ref()) {
                        let limits = cap.effective_limits(source);
                        sent_dims = Some((limits.width, limits.height));
                        text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::video(ssrc, Some((video_ssrc, rtx_ssrc, Context::Stream, Some(limits))))).await?;
                        announce_update_pending = false;
                    }
                    // A new source's capture; the first one started before the connection.
                    if (enabled || waiting) && capture.is_none() && capture_task.is_none()
                        && capture_stop.is_none() && let Some(source) = source.clone()
                    {
                        let (task, guard) = spawn_capture(
                            source,
                            active_outbound_codec,
                            pending_capture_bitrate.take(),
                            &frame_send,
                            &audio_send,
                            &dropped,
                            &join.session_id,
                            #[cfg(target_os = "macos")]
                            events.clone(),
                        );
                        capture_task = Some(task);
                        _clip_guard = guard;
                    }
                    if let Some(capture) = &capture {
                        let want_local = controls.borrow().local_preview;
                        if want_local != last_local_preview {
                            last_local_preview = want_local;
                            capture.set_local_preview_enabled(want_local);
                        }
                        if let Some(failed) = capture.take_codec_failure() {
                            warn!(
                                codec = failed.wire_name(),
                                "hardware encoder failed at runtime; falling back to H264"
                            );
                            codecs.disable_encode(failed);
                            // The server may have chosen another codec in the meantime; that one goes on.
                            if active_outbound_codec == failed {
                                active_outbound_codec = VideoCodec::H264;
                                if let Some(h264) = codecs.entry_for(VideoCodec::H264)
                                    && let Some(sender) = sender.as_mut()
                                {
                                    sender.set_codec(
                                        VideoCodec::H264,
                                        h264.payload_type,
                                        h264.rtx_payload_type,
                                    );
                                }
                                while frames.try_recv().is_ok() {}
                                awaiting_keyframe = true;
                                sent_keyframe = false;
                            }
                            if ws.is_some() && transport.is_some() && !resuming {
                                text_or_resume(
                                    &mut ws,
                                    &mut reconnect,
                                    true,
                                    signal::session_update(&codecs),
                                )
                                .await?;
                            }
                        }
                    }
                    // After a failure was taken: told the old choice first, a capture whose codec had just failed would
                    // go back to it.
                    if codec_unsynced && let Some(capture) = &capture {
                        codec_unsynced = false;
                        capture.set_codec(active_outbound_codec);
                    }
                    if let Some(capture) = &capture && let Some(reason) = capture.end_reason() {
                        debug!(?reason, "stream capture ended");
                        if let Some(sock) = ws.as_mut() {
                            let _ = text(sock, signal::video(ssrc, None)).await;
                        }
                        return Ok(reason);
                    }
                    // Announce the source once, as soon as both ends are ready for it.
                    if !announced && ws.is_some() && transport.is_some() && !discovering && !resuming && let (Some(source), Some(cap)) = (source.as_ref(), capture.as_ref()) {
                        let limits = cap.effective_limits(source);
                        sent_dims = Some((limits.width, limits.height));
                        let bitrate = limits.bitrate;
                        let min_bitrate = overrides
                            .min_bitrate
                            .unwrap_or(STREAM_MIN_BITRATE)
                            .clamp(screen::BITRATE_OVERRIDE_MIN, screen::BITRATE_OVERRIDE_MAX)
                            .min(bitrate);
                        let start = overrides.start_bitrate.map_or_else(
                            || stream_start_bitrate(bitrate),
                            |s| s.clamp(min_bitrate, bitrate),
                        );
                        let mut video = VideoSender::new(video_ssrc, rtx_ssrc, min_bitrate, start, bitrate);
                        if let Some(entry) = codecs
                            .entry_for(active_outbound_codec)
                            .or_else(|| codecs.entry_for(VideoCodec::H264))
                        {
                            video.set_codec(
                                entry.codec,
                                entry.payload_type,
                                entry.rtx_payload_type,
                            );
                        }
                        video.set_keyframe_interval(keyframe_interval);
                        video.set_screen_share(true);
                        video.set_congestion_window(true);
                        video.set_framerate(limits.framerate);
                        video.set_round_trip(stream_round_trip(&loss_tracker, video_ssrc, ssrc, now));
                        sender = Some(video);
                        text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::video(ssrc, Some((video_ssrc, rtx_ssrc, Context::Stream, Some(limits))))).await?;
                        announced = true;
                        debug!("stream source announced");
                    }
                    let open = secure && announced && transport.is_some() && !discovering;
                    if !open {
                        // Pictures of a capture that runs ahead of the connection reach nobody, and those behind them
                        // need a new keyframe.
                        while frames.try_recv().is_ok() {
                            awaiting_keyframe = true;
                            sent_keyframe = false;
                        }
                        if !sent_keyframe {
                            while sound.try_recv().is_ok() {}
                            pending_audio.clear();
                        }
                    } else if !media_open
                        && awaiting_keyframe
                        && !sent_keyframe
                        && let Some(capture) = &capture
                    {
                        send_watch.forced(Force::Secured);
                        capture.force_keyframe();
                    }
                    media_open = open;
                    if !secure && let Some(sender) = sender.as_mut() {
                        sender.clear();
                        awaiting_keyframe = true;
                        sent_keyframe = false;
                        live_announced = false;
                    }
                    if sender.as_ref().is_some_and(|sender| sender.stale(now)) {
                        if let Some(sender) = sender.as_mut() {
                            sender.clear();
                        }
                        awaiting_keyframe = true;
                        sent_keyframe = false;
                        send_watch.pacer_stalls += 1;
                        warn!("stream pacer made no progress for half a second; its queue was dropped");
                        if let Some(capture) = &capture {
                            send_watch.forced(Force::PacerStalled);
                            capture.force_keyframe();
                        }
                    }
                    if let Some(capture) = &capture {
                        // Backpressure before the encoder; a picture lost after it restarts the chain.
                        capture.hold(!overrides.prevent_frame_drop && frames.len() >= HOLD_AT);
                        if dropped.swap(false, Ordering::AcqRel) {
                            debug!("stream picture queue full; asking for a keyframe");
                            send_watch.queue_full += 1;
                            send_watch.forced(Force::QueueFull);
                            capture.force_keyframe();
                        }
                    }
                    // A stream that waits for a keyframe longer than an encoder needs to make one: ask the encoder
                    // every second (each refused picture asks too), and back off the warning so a minimized window
                    // does not flood logs every second for minutes.
                    if sending && secure && capture.is_some() && sender.is_some() {
                        let action = send_watch.awaiting_action(awaiting_keyframe, now);
                        if action.ask && let Some(capture) = &capture {
                            if action.warn {
                                let (queued, age) = sender.as_ref().map_or((0, Duration::ZERO), |s| s.queue_state(now));
                                warn!(
                                    waited_ms = send_watch.awaiting_ms(now),
                                    since_keyframe_ms = sender.as_ref().and_then(|s| s.since_keyframe(now)).map(|d| d.as_millis() as u64),
                                    dropped_awaiting = send_watch.dropped_awaiting,
                                    pacer_queue = queued,
                                    pacer_age_ms = age.as_millis() as u64,
                                    "stream still waits for a keyframe from the encoder; asking again"
                                );
                            }
                            send_watch.forced(Force::Escalated);
                            capture.force_keyframe();
                        }
                    }
                    // Media leaves but no transport-wide feedback describes it any more: the server stopped hearing
                    // this socket while its own reports still arrive. A fresh socket (`fastUdpReconnect`) brings the
                    // path back; when it does not, the connection ends as NO_ROUTE and is connected again. Without
                    // either the viewers keep the last picture until the share is started again.
                    let verdict = sender
                        .as_ref()
                        .map(|sender| outbound_watch.poll(now, sender.stats_snapshot().packets_sent));
                    if verdict == Some(crate::outbound_watch::Verdict::GiveUp) {
                        warn!(
                            silent_ms = outbound_watch.silent_for(now).map(|d| d.as_millis() as u64),
                            reconnects = outbound_watch.reconnects,
                            udp_send_failures = udp_failures.failed_packets,
                            last_udp_error = ?udp_failures.last_error,
                            keepalive_echoes,
                            "stream media still gets no transport-wide feedback on a fresh socket; no route"
                        );
                        return Err(NO_FEEDBACK_ROUTE);
                    }
                    if verdict == Some(crate::outbound_watch::Verdict::Reconnect) {
                        warn!(
                            silent_ms = outbound_watch.silent_for(now).map(|d| d.as_millis() as u64),
                            reconnects = outbound_watch.reconnects,
                            udp_send_failures = udp_failures.failed_packets,
                            last_udp_error = ?udp_failures.last_error,
                            keepalive_echoes,
                            "stream media gets no transport-wide feedback; fast UDP reconnect"
                        );
                        if let Some(peer) = udp_peer
                            && let Some(fresh_udp) = rebind_udp(peer).await
                        {
                            qos_flow = None;
                            qos_wanted = None;
                            udp = Some(fresh_udp);
                            sync_stream_qos(
                                udp.as_ref(),
                                &mut qos_flow,
                                &mut qos_wanted,
                                crate::prefs().qos(),
                            );
                            udp_failures.reset();
                            next_udp_ping = now;
                            if let Some(capture) = &capture {
                                send_watch.forced(Force::UdpReconnect);
                                capture.force_keyframe();
                            }
                        }
                    }
                    if let (Some(sender), Some(capture)) = (sender.as_mut(), &capture)
                        && let Some(bitrate) = sender.tick_rate(now)
                    {
                        capture.set_bitrate(bitrate);
                        debug!(bitrate, "stream bit rate steered");
                    }
                    if let (Some(sender), Some(capture)) = (sender.as_ref(), &capture) {
                        let interval = sender.cwnd_drop_interval();
                        if interval != cwnd_drop {
                            debug!(?interval, "stream congestion window drop interval changed");
                            cwnd_drop = interval;
                            capture.drop_every(interval);
                        }
                    }
                    if let (Some(sender), Some(capture)) = (sender.as_ref(), &capture)
                        && secure
                        && sender.periodic_keyframe_due(now)
                    {
                        send_watch.forced(Force::Periodic);
                        capture.force_keyframe();
                    } else if secure
                        && !clients.is_empty()
                        && !controls.borrow().paused
                        && overrides.keyframe_interval_ms.is_none()
                        && let (Some(sender), Some(capture)) = (sender.as_mut(), &capture)
                        && sender.recovery_keyframe_due(now)
                    {
                        clip_keyframe_asked = Some(now);
                        send_watch.forced(Force::Recovery);
                        capture.force_keyframe();
                    }
                    if let (Some(sender), Some(capture)) = (sender.as_ref(), &capture)
                        && secure
                        && clip_keyframe_due(
                            _clip_guard.as_ref().is_some_and(|guard| guard.0.recording()),
                            sender.since_keyframe(now),
                            clip_keyframe_asked.map(|at| now.saturating_duration_since(at)),
                        )
                    {
                        clip_keyframe_asked = Some(now);
                        send_watch.forced(Force::Clip);
                        capture.force_keyframe();
                    }
                    // System audio: stereo 20 ms frames into Opus, DAVE, soundshare.
                    while let Ok(chunk) = sound.try_recv() {
                        pending_audio.extend(chunk.samples);
                    }
                    while pending_audio.len() > AUDIO_BACKLOG {
                        pending_audio.drain(..1920);
                    }
                    // Every whole frame the capture has delivered goes now. One frame per tick let the backlog grow with
                    // each late tick and with the device clock running ahead of ours, until the oldest 20 ms was cut.
                    let audio_open = secure && !controls.borrow().paused && sent_keyframe;
                    while audio_open && pending_audio.len() >= 1920 {
                        let stereo: Vec<f32> = pending_audio.drain(..1920).collect();
                        soundshare_peak = stereo.iter().fold(soundshare_peak, |peak, s| peak.max(s.abs()));
                        // Soundshare speaking goes out once the socket can take it; while it resumes, the next frame
                        // tries again.
                        if !audio_speaking && !resuming && ws.is_some() {
                            text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::speaking_flags(2, ssrc)).await?;
                            audio_speaking = reconnect.is_none();
                        }
                        let encoder = audio_encoder.as_mut().ok_or("Stream audio encoder missing")?;
                        let length = encoder.encode_float(&stereo, &mut encoded).map_err(|_| "Stream audio encoding failed")?;
                        let data = dave.encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &encoded[..length]).map_err(|_| "DAVE stream audio encryption failed")?.into_owned();
                        let waiting = (pending_audio.len() / 2 + 960) as u32;
                        let audio_timestamp = audio_clock_out.stamp(now, waiting);
                        let header = rtp::header(audio_sequence, audio_timestamp, ssrc);
                        if let Some(crypto) = transport.as_mut() {
                            let wire = crypto.seal_soundshare(&header, &data, now)?;
                            if let Some(socket) = &udp {
                                if udp_failures.send(socket, &wire, "Stream audio UDP send failed").is_err() {
                                    if let Some(peer) = udp_peer
                                        && let Some(fresh_udp) = rebind_udp(peer).await
                                    {
                                        debug!("stream audio UDP send outage triggered fast UDP reconnect");
                                        qos_flow = None;
                                        qos_wanted = None;
                                        udp = Some(fresh_udp);
                                        sync_stream_qos(
                                            udp.as_ref(),
                                            &mut qos_flow,
                                            &mut qos_wanted,
                                            crate::prefs().qos(),
                                        );
                                        udp_failures.reset();
                                    } else {
                                        return Err("Stream audio UDP send failed");
                                    }
                                }
                                outbound_audio_packets += 1;
                                outbound_audio_bytes += wire.len() as u64;
                                outbound_audio_frames += 1;
                                last_audio_timestamp = audio_timestamp;
                            }
                        }
                        audio_sequence = audio_sequence.wrapping_add(1);
                    }
                    if !secure {
                        pending_audio.clear();
                    }
                    if !shown_locally && now >= local_preview_at && let Some(capture) = &capture {
                        local_preview_at = now + LOCAL_PREVIEW_INTERVAL;
                        let (local_preview, previews) = {
                            let ctrl = controls.borrow();
                            (ctrl.local_preview, ctrl.previews)
                        };
                        if (local_preview || previews)
                            && let Some(picture) = capture.preview()
                        {
                            if local_preview && hub.has_sink() {
                                hub.deliver(RemoteFrame {
                                    user: owner,
                                    source: VideoSource::Stream(owner),
                                    picture: picture.clone(),
                                    colour: dc_media::Colour::default(),
                                });
                            }
                            last_preview = Some(picture);
                        }
                    }
                    // Preview: the official client waits for a real picture, then uploads every five minutes.
                    if secure && sent_keyframe && controls.borrow().previews && now >= preview_at && let Some(capture) = &capture {
                        // A real share cuts the thumbnail only while one is asked for: the first ask starts it, a
                        // later tick finds it.
                        let picture = if shown_locally { capture.preview() } else { last_preview.clone() };
                        if let Some(picture) = picture {
                            if let Some(jpeg) = jpeg_thumbnail(&picture)
                                && capture.frame_epoch() == capture_epoch
                            {
                                let _ = events.send(StreamEvent::Preview { jpeg });
                                previewed = true;
                            }
                            let paused = controls.borrow().paused;
                            preview_at = now + if previewed && !paused { PREVIEW_INTERVAL } else if paused { PREVIEW_PAUSED_INTERVAL } else { PREVIEW_FIRST * 20 };
                        }
                    }
                    if enabled && now >= next_sr_at {
                        next_sr_at = now + Duration::from_secs(2);
                        if let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                            let (ntp_sec, ntp_frac) = rtp::ntp_now();
                            let ntp_mid = rtp::ntp_middle(ntp_sec, ntp_frac);
                            if outbound_audio_packets > last_sr_audio_packets && ssrc != 0 {
                                let (header, body) = rtp::sender_report(
                                    ssrc,
                                    ntp_sec,
                                    ntp_frac,
                                    audio_clock_out.now(now).unwrap_or(last_audio_timestamp),
                                    outbound_audio_packets as u32,
                                    outbound_audio_bytes as u32,
                                );
                                if let Ok(wire) = crypto.seal_rtcp(&header, &body)
                                    && socket.try_send(&wire).is_ok()
                                {
                                    udp_failures.sent_packets += 1;
                                    udp_failures.sent_bytes += wire.len() as u64;
                                    loss_tracker.record_sender_report(ssrc, ntp_mid, now);
                                    last_sr_audio_packets = outbound_audio_packets;
                                }
                            }
                            if announced
                                && video_ssrc != 0
                                && let Some(sender) = sender.as_ref()
                            {
                                let vs = sender.stats_snapshot();
                                if vs.packets_sent > last_sr_video_packets {
                                    let (header, body) = rtp::sender_report(
                                        video_ssrc,
                                        ntp_sec,
                                        ntp_frac,
                                        vs.last_timestamp,
                                        vs.packets_sent as u32,
                                        vs.bytes_sent as u32,
                                    );
                                    if let Ok(wire) = crypto.seal_rtcp(&header, &body)
                                        && socket.try_send(&wire).is_ok()
                                    {
                                        udp_failures.sent_packets += 1;
                                        udp_failures.sent_bytes += wire.len() as u64;
                                        loss_tracker.record_sender_report(video_ssrc, ntp_mid, now);
                                        last_sr_video_packets = vs.packets_sent;
                                    }
                                }
                            }
                        }
                    }
                    if let Some(update) = loss_tracker.poll_emit(now, false) {
                        outbound_loss_rate = update.percent;
                    }
                } else {
                    // Watching: audio flows directly into CallPlayout (or legacy VideoHub fallback if headless).
                    let mut watch_audio = WatchAudio {
                        playout: playout.as_deref(),
                        was_active: &mut was_watch_active,
                        stream_gen,
                        owner,
                        mixer: &mut mixer,
                        hub: &hub,
                        audio_queue,
                        audio_clock: &mut audio_clock,
                    };
                    tick_watch_audio(&dave, transport_ready, &mut watch_audio, now);
                    if secure {
                        // Repairs that expired since the last packet; arrivals are handed over as they come.
                        tally[3] += receive::hand_over(&mut receivers, &mut decoders, &mut dave, now);
                        let unsupported = decoders.take_unsupported();
                        if !unsupported.is_empty() {
                            let mut changed = false;
                            for failed in unsupported {
                                if codecs.disable_decode(failed) {
                                    changed = true;
                                }
                            }
                            if changed && ws.is_some() && transport.is_some() && !resuming {
                                text_or_resume(
                                    &mut ws,
                                    &mut reconnect,
                                    true,
                                    signal::session_update(&codecs),
                                )
                                .await?;
                            }
                        }
                        if let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                            for (header, body) in receivers.feedback(ssrc, now) {
                                // Feedback is best effort: a transient UDP error is only a lost RTCP packet.
                                if let Ok(wire) = crypto.seal_rtcp(&header, &body) {
                                    udp_failures.send_best_effort(socket, &wire);
                                }
                            }
                        }
                        if ws.is_some() && !resuming && now >= sink_wants_at && hub.has_sink() {
                            text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::media_sink_wants(100)).await?;
                            sink_wants_at = now + SINK_WANTS_INTERVAL;
                        }
                    }
                }
                if now >= tally_at {
                    let (numbered, unnumbered) = receivers.transport_counts();
                    let counts = receivers.tally();
                    let (received, video_kbps) = counts.since(&last_received, now.saturating_duration_since(last_tally_at));
                    last_received = counts;
                    last_tally_at = now;
                    let decoded = (!sending).then(|| decoders.video_stats(owner)).flatten().unwrap_or_default();
                    let (soundshare_clock_jumps, soundshare_longest_wait_ms) = audio_clock_out.take_tally();
                    let sent_peak = std::mem::take(&mut soundshare_peak);
                    let (stream_audio_underruns, stream_audio_trimmed) = playout.as_ref().map_or_else(
                        || hub.stream_audio_counts(owner),
                        |p| (p.stats_snapshot().stream_underruns, 0),
                    );
                    debug!(
                        received = tally[0],
                        opened = tally[1],
                        video_packets = tally[2],
                        pictures = tally[3],
                        sending,
                        ready = dave.ready,
                        transport_cc_packets = numbered,
                        without_transport_cc = unnumbered,
                        video_kbps,
                        width = decoded.width,
                        height = decoded.height,
                        decoded_fps,
                        frames_decoded = decoded.frames_decoded,
                        keyframes_decoded = decoded.keyframes_decoded,
                        nacks_sent = received.nacks,
                        plis_sent = received.plis,
                        rtx_repaired = received.repaired,
                        rtx_received = received.rtx_received,
                        rtx_unknown_ssrc = received.rtx_unknown_ssrc,
                        rtx_outside_window = received.rtx_outside_window,
                        rtx_late = received.rtx_late,
                        unknown_payload_type = received.unknown_payload_type,
                        video_unknown_ssrc = received.video_unknown_ssrc,
                        holes_expired = received.expired,
                        window_resets = received.window_resets,
                        transport_feedback_sent = received.feedback_reports,
                        transport_feedback_late = received.feedback_late,
                        transport_feedback_missing = received.feedback_missing,
                        receiver_reports_sent = received.receiver_reports,
                        dave_failures = received.dave_failures,
                        refused_awaiting_keyframe = received.refused,
                        decoder_queue_drops = received.decoder_dropped,
                        decoder_keyframe_requests = received.decoder_lost,
                        keyframes_accepted = received.keyframes,
                        dave_unknown_sender = received.dave_unknown,
                        freezes = received.freezes,
                        frozen_ms = received.frozen_ms,
                        receive_resyncs = received.resyncs,
                        decoder_restarts = received.decoder_restarts,
                        stream_audio_underruns,
                        stream_audio_trimmed,
                        stream_audio_ssrc = stream_audio_ssrc.unwrap_or(0),
                        stream_audio_packets,
                        outbound_audio_packets,
                        soundshare_speaking = audio_speaking,
                        soundshare_clock_jumps,
                        soundshare_longest_wait_ms,
                        soundshare_peak = sent_peak,
                        soundshare_failed = capture.as_ref().is_some_and(Capture::soundshare_failed),
                        repairs_sent = sender.as_ref().map_or(0, |sender| sender.repairs),
                        udp_sent = udp_failures.sent_packets,
                        udp_send_failures = udp_failures.failed_packets,
                        last_udp_error = ?udp_failures.last_error,
                        keepalive_echoes,
                        udp_reconnects = outbound_watch.reconnects,
                        bitrate = sender.as_ref().map_or(0, VideoSender::bitrate),
                        "stream packet tally"
                    );
                    if let Some(sender) = sender.as_ref() {
                        let estimation = sender.estimation(transport.as_ref());
                        debug!(
                            bitrate = sender.bitrate(),
                            delay_estimate = estimation.delay_estimate,
                            acknowledged = estimation.acknowledged,
                            overusing = estimation.overusing,
                            overuses = estimation.overuses,
                            feedback_reports = estimation.feedback_reports,
                            packets_acked = estimation.packets_acked,
                            packets_lost = estimation.packets_lost,
                            packets_unknown = estimation.packets_unknown,
                            probe_clusters_sent = estimation.probe_clusters_sent,
                            probe_clusters_dropped = estimation.probe_clusters_dropped,
                            probe_results = estimation.probe_results,
                            probe_refused = estimation.probe_refused,
                            last_probe = estimation.last_probe,
                            application_limited = estimation.application_limited,
                            padding_packets = estimation.padding_packets,
                            transport_cc = estimation.transport_cc,
                            receiver_reports = estimation.receiver_reports,
                            rembs = estimation.rembs,
                            fallback = estimation.fallback,
                            rtt_ms = loss_tracker.receiver_rtt(video_ssrc, now).map(|rtt| rtt.as_millis() as u64),
                            target = estimation.target,
                            encoder_rate = estimation.encoder_rate,
                            dropped_pictures = estimation.dropped_pictures,
                            last_remb = ?estimation.last_remb,
                            last_loss_q8 = ?estimation.last_loss,
                            cuts_delay = estimation.cuts.delay,
                            cuts_probe = estimation.cuts.probe,
                            cuts_loss = estimation.cuts.loss,
                            cuts_remb = estimation.cuts.remb,
                            "stream send-side estimation"
                        );
                        let keyframes = sender.keyframes.since(&last_keyframes);
                        last_keyframes = sender.keyframes;
                        let (pacer_queue, pacer_age) = sender.queue_state(now);
                        let watch = send_watch.take();
                        debug!(
                            plis_received = keyframes.plis,
                            firs_received = keyframes.firs,
                            rtx_not_in_history = keyframes.rtx_not_in_history,
                            requests_honored = keyframes.honored,
                            requests_already_answered = keyframes.answered_already,
                            requests_rate_limited = keyframes.rate_limited,
                            keyframes_queued = keyframes.queued,
                            pictures_queued = keyframes.pictures,
                            pictures_from_encoder = watch.pictures,
                            dropped_awaiting_keyframe = watch.dropped_awaiting,
                            dropped_unsecure = watch.dropped_unsecure,
                            pacer_refused = watch.pacer_refused,
                            pacer_stalls = watch.pacer_stalls,
                            picture_errors = watch.picture_errors,
                            capture_queue_full = watch.queue_full,
                            forced = ?watch.forces,
                            awaiting_keyframe,
                            since_keyframe_ms = sender.since_keyframe(now).map(|d| d.as_millis() as u64),
                            pacer_queue,
                            pacer_age_ms = pacer_age.as_millis() as u64,
                            "stream keyframe tally"
                        );
                    }
                    tally = [0; 4];
                    tally_at = now + Duration::from_secs(5);
                }
                if now >= stats_at {
                    #[cfg(feature = "sim")]
                    if !sending && crate::sim::active() {
                        crate::sim::publish_stream_received(&join.session_id, owner, receivers.tally());
                    }
                    let sf_version = if dave.ready || dave.unencrypted() {
                        u32::from(dave.protocol())
                    } else {
                        0
                    };
                    let video_snap = sender.as_ref().map(VideoSender::stats_snapshot);
                    let est = sender.as_ref().map(|s| s.estimation(transport.as_ref()));
                    let video_sources = receivers.video_sources_snapshot();
                    let dec = (!sending).then(|| decoders.video_stats(owner)).flatten();

                    if now >= fps_at {
                        let secs = now.saturating_duration_since(last_fps_at).as_secs_f32().max(0.25);
                        let enc_total = video_snap.as_ref().map_or(0, |v| v.frames_encoded);
                        encoded_fps = ((enc_total.saturating_sub(prev_encoded_frames)) as f32 / secs).round() as u32;
                        prev_encoded_frames = enc_total;
                        let dec_total = dec.as_ref().map_or(0, |d| d.frames_decoded);
                        decoded_fps = ((dec_total.saturating_sub(prev_decoded_frames)) as f32 / secs).round() as u32;
                        prev_decoded_frames = dec_total;
                        last_fps_at = now;
                        fps_at = now + Duration::from_secs(1);
                    }

                    let mut inbound: HashMap<u64, InboundUserStats> = HashMap::new();
                    if !sending {
                        let mut owner_stats = InboundUserStats::default();
                        if let Some(p) = &playout {
                            let snap = p.stats_snapshot();
                            if let Some(spk) = snap.stream_speakers.iter().find(|s| s.user == owner) {
                                owner_stats.audio = Some(InboundAudioStats {
                                    ssrc: spk.ssrc,
                                    codec: "opus",
                                    payload_type: rtp::OPUS_PAYLOAD_TYPE,
                                    bytes_received: stream_audio_bytes,
                                    packets_received: stream_audio_packets.max(spk.stats.packets_received),
                                    packets_lost: spk.stats.packets_lost,
                                    packets_late: spk.stats.packets_late,
                                    packets_discarded: spk.packets_discarded,
                                    fec_recovered: spk.stats.fec_recovered,
                                    jitter_ms: receivers.audio_jitter_ms(spk.ssrc),
                                    jitter_buffer_ms: spk.jitter_buffer_ms as u32,
                                    jitter_buffer_preferred_ms: spk.target_delay_ms,
                                    audio_level: spk.audio_level,
                                    decoding_muted_output: spk.decoding_muted_output,
                                    concealed_samples: spk.stats.concealed_samples,
                                    concealment_events: spk.stats.concealment_events,
                                    accelerated_samples: spk.stats.accelerated_samples,
                                    expanded_samples: spk.stats.expanded_samples,
                                    underrun_samples: spk.stats.underrun_samples,
                                    flushes: spk.stats.flushes,
                                    op_normal: spk.stats.op_normal,
                                    op_expand: spk.stats.op_expand,
                                    op_accelerate: spk.stats.op_accelerate,
                                    op_preemptive_expand: spk.stats.op_preemptive_expand,
                                    op_cng: spk.stats.op_cng,
                                    secure_frames_protocol_version: sf_version,
                                });
                            }
                        }
                        if let Some(src) = video_sources.iter().find(|s| s.user == owner) {
                            owner_stats.video = Some(InboundVideoStats {
                                ssrc: src.ssrc,
                                rtx_ssrc: src.rtx_ssrc,
                                codec: src.codec.wire_name(),
                                payload_type: src.payload_type,
                                width: dec.as_ref().map_or(0, |d| d.width),
                                height: dec.as_ref().map_or(0, |d| d.height),
                                bytes_received: src.bytes_received,
                                packets_received: src.packets_received,
                                packets_lost: src.packets_lost,
                                frames_received: dec.as_ref().map_or(0, |d| d.frames_received),
                                frames_decoded: dec.as_ref().map_or(0, |d| d.frames_decoded),
                                key_frames_decoded: dec.as_ref().map_or(0, |d| d.keyframes_decoded),
                                fps_decoded: decoded_fps,
                                jitter_ms: src.jitter_ms,
                                nacks: src.nacks,
                                plis: src.plis,
                                firs: 0,
                                freeze_count: 0,
                                total_freezes_duration_ms: 0,
                                decoder_implementation_name: dec.and_then(|d| d.decoder_name),
                                secure_frames_protocol_version: sf_version,
                            });
                        }
                        if owner_stats.audio.is_some() || owner_stats.video.is_some() {
                            inbound.insert(owner, owner_stats);
                        }
                    }

                    let avail_bitrate = est.as_ref().map_or(0, |e| e.target);
                    let delay_ms = est.as_ref().map_or(0, |e| e.delay_estimate);
                    let (out_w, out_h) = sent_dims.unwrap_or((0, 0));
                    let audio_packets_lost = if sending && ssrc != 0 {
                        loss_tracker.packets_lost(ssrc, now)
                    } else {
                        0
                    };
                    let audio_fraction_lost = if sending && ssrc != 0 {
                        loss_tracker.fraction_lost(ssrc, now)
                    } else {
                        0.0
                    };
                    let tracked_video_lost = video_snap.as_ref().map_or(video_packets_lost, |vs| {
                        video_packets_lost.max(loss_tracker.packets_lost(vs.video_ssrc, now))
                    });
                    let rr_stats = if sending {
                        loss_tracker.receiver_reports(now, avail_bitrate)
                    } else {
                        Vec::new()
                    };
                    let outbound = if sending {
                        OutboundStats {
                            audio: (ssrc != 0).then_some(OutboundAudioStats {
                                ssrc,
                                codec: "opus",
                                payload_type: rtp::OPUS_PAYLOAD_TYPE,
                                bitrate: 128_000,
                                bytes_sent: outbound_audio_bytes,
                                packets_sent: outbound_audio_packets,
                                packets_lost: audio_packets_lost,
                                fraction_lost: audio_fraction_lost,
                                frames_captured: outbound_audio_frames,
                                audio_level: 0.0,
                                audio_detected: None,
                                encrypt_success_count: outbound_audio_frames,
                                encrypt_failure_count: 0,
                                secure_frames_protocol_version: sf_version,
                            }),
                            video: video_snap.as_ref().map(|vs| OutboundVideoStats {
                                ssrc: vs.video_ssrc,
                                rtx_ssrc: vs.rtx_ssrc,
                                codec: sender
                                    .as_ref()
                                    .map_or(active_outbound_codec, VideoSender::codec)
                                    .wire_name(),
                                payload_type: sender
                                    .as_ref()
                                    .map_or(rtp::H264_PAYLOAD_TYPE, VideoSender::payload_type),
                                bitrate_target: avail_bitrate,
                                bitrate_actual: est.as_ref().map_or(0, |e| e.encoder_rate),
                                bytes_sent: vs.bytes_sent,
                                packets_sent: vs.packets_sent,
                                packets_lost: tracked_video_lost,
                                width: out_w,
                                height: out_h,
                                fps_encoded: encoded_fps,
                                frames_encoded: vs.frames_encoded,
                                frames_delivered: delivered_offset
                                    .saturating_add(capture.as_ref().map_or(0, Capture::delivered)),
                                encode_busy_us: 0,
                                sampled_at: Some(now.into_std()),
                                frames_dropped: est.as_ref().map_or(0, |e| e.dropped_pictures),
                                key_frames_encoded: vs.keyframes_encoded,
                                qp_sum: 0,
                                nacks: vs.nacks,
                                plis: vs.plis,
                                firs: 0,
                                encoder_implementation_name: Some(
                                    capture
                                        .as_ref()
                                        .map_or("OpenH264", Capture::encoder_name)
                                        .into(),
                                ),
                                average_encode_time_ms: 0.0,
                                encrypt_success_count: vs.frames_encoded,
                                encrypt_failure_count: 0,
                                secure_frames_protocol_version: sf_version,
                            }),
                        }
                    } else {
                        OutboundStats::default()
                    };

                    hub.stream_stats().upsert(StreamStats {
                        stream_key: stream_key_str.clone(),
                        owner_id: owner,
                        sending,
                        connected: enabled || waiting,
                        paused: controls.borrow().paused,
                        remote_video_wants: remote_wants.state(),
                        outbound_loss_rate,
                        soundshare_failed: capture.as_ref().is_some_and(Capture::soundshare_failed),
                        screenshare: capture.as_ref().and_then(Capture::screenshare_stats),
                        transport: TransportStats {
                            hostname: Some(diag_host.clone()),
                            local_address: udp
                                .as_ref()
                                .and_then(|s| s.local_addr().ok())
                                .map(|a| a.to_string()),
                            media_session_id: media_session_id.clone(),
                            ping_ms,
                            available_outgoing_bitrate: avail_bitrate,
                            outbound_bitrate_estimate: avail_bitrate,
                            inbound_bitrate_estimate: 0,
                            outbound_bytes: udp_failures.sent_bytes,
                            inbound_bytes,
                            outbound_packets: udp_failures.sent_packets,
                            inbound_packets,
                            delay_estimate_ms: delay_ms,
                            pacer_delay_ms: 0,
                            decryption_failures,
                            routing_time_ms,
                            tls_version: tls_version.map(str::to_string),
                            mode: transport.as_ref().map(|t| t.mode_name().to_string()),
                            secure_frames_protocol_version: sf_version,
                            output_device_underruns: playout
                                .as_ref()
                                .map_or(0, |p| p.stats_snapshot().stream_underruns),
                            receiver_reports: rr_stats,
                        },
                        outbound,
                        inbound,
                    });
                    stats_at = now + Duration::from_millis(250);
                }
            },
            result = async { match &udp { Some(socket) => socket.recv(&mut packet).await, None => std::future::pending().await } } => {
                let length = match result {
                    Ok(length) => length,
                    Err(error) if transient_receive(&error) => continue,
                    Err(_) => return Err("Stream UDP receive failed"),
                };
                if length > rtp::MAX_PACKET {
                    continue;
                }
                if discovering {
                    let Ok((address, port)) = rtp::discovery_response(&packet[..length], ssrc) else {
                        continue;
                    };
                    let elapsed_ms = discovery_started.elapsed().as_millis() as u64;
                    routing_time_ms = Some(elapsed_ms);
                    log_ws_stage_ok("stream", "udp_discovery", &diag_host, diag_port, elapsed_ms, None);
                    let mode = mode.ok_or("Missing voice encryption mode")?;
                    text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::select_protocol(address, port, mode, &rtc_connection_id, &codecs)).await?;
                    discovering = false;
                    continue;
                }
                inbound_packets += 1;
                inbound_bytes += length as u64;
                tally[0] += 1;
                if rtp::is_keepalive(&packet[..length]) {
                    // The server echoes every keepalive: it still hears this socket.
                    keepalive_echoes += 1;
                    if let Some(ms) = udp_ping.echo(&packet[..length], Instant::now()) {
                        receivers.set_path(udp_ping.path());
                        ping_ms = Some(ms.round() as u64);
                    }
                    continue;
                }
                let Some(crypto) = &transport else { continue };
                if rtp::is_rtcp(&packet[..length]) {
                    let now = Instant::now();
                    let Some(compound) = crypto.open_rtcp(&packet[..length]) else {
                        if length >= 12 {
                            decryption_failures += 1;
                        }
                        continue;
                    };
                    if !sending {
                        receivers.sender_reports(&compound, now);
                    }
                    let mut resolved_twcc = Vec::new();
                    if sending {
                        let mut our_ssrcs = [0u32; 3];
                        let mut n_ssrcs = 0;
                        if ssrc != 0 {
                            our_ssrcs[n_ssrcs] = ssrc;
                            n_ssrcs += 1;
                        }
                        if announced && video_ssrc != 0 {
                            our_ssrcs[n_ssrcs] = video_ssrc;
                            n_ssrcs += 1;
                        }
                        if announced && rtx_ssrc != 0 {
                            our_ssrcs[n_ssrcs] = rtx_ssrc;
                            n_ssrcs += 1;
                        }
                        let mut saw_rr = false;
                        if let Some(outbound) =
                            rtp::outbound_rtcp(&compound, &our_ssrcs[..n_ssrcs])
                        {
                            for block in outbound.reports {
                                saw_rr = true;
                                loss_tracker.observe_report_block(block, now);
                            }
                            if !outbound.transport.is_empty()
                                && let Some(crypto) = transport.as_mut()
                            {
                                let first_twcc = crypto.sent.reports == 0;
                                for report in &outbound.transport {
                                    let packets = crypto.sent.feedback(report);
                                    loss_tracker.observe_transport(&packets, now);
                                    resolved_twcc.push(packets);
                                }
                                outbound_watch.feedback(
                                    sender.as_ref().map_or(0, |sender| sender.stats_snapshot().packets_sent),
                                );
                                if first_twcc {
                                    debug!(
                                        "transport-wide feedback received; send-side estimation runs"
                                    );
                                }
                            }
                        }
                        if saw_rr && let Some(update) = loss_tracker.poll_emit(now, true) {
                            outbound_loss_rate = update.percent;
                        }
                    }
                    if let Some(sender) = sender.as_mut()
                        && let Some(feedback) = rtp::feedback(&compound, video_ssrc)
                        && announced
                        && dave.media_secure()
                    {
                        if let Some(cum) = feedback.cumulative_lost {
                            video_packets_lost = video_packets_lost.max(cum);
                        }
                        if let Some(crypto) = transport.as_ref() {
                            sender.set_in_flight(crypto.sent.in_flight());
                        }
                        sender.set_round_trip(stream_round_trip(&loss_tracker, video_ssrc, ssrc, now));
                        if sender.feedback_resolved(&feedback, &resolved_twcc, now)
                            && let Some(capture) = &capture
                        {
                            send_watch.forced(Force::Viewer);
                            capture.force_keyframe();
                        }
                    }
                    continue;
                }
                if sending {
                    continue;
                }
                let Some(rtp) = crypto.open(&packet[..length]) else {
                    if length >= 12 {
                        decryption_failures += 1;
                    }
                    continue;
                };
                tally[1] += 1;
                let arrived = Instant::now();
                receivers.observe_transport(rtp.ssrc, rtp.transport_sequence, arrived);
                if !dave.media_ready() {
                    continue;
                }
                match rtp.payload_type {
                    rtp::OPUS_PAYLOAD_TYPE => {
                        receivers.observe_audio(rtp.ssrc, rtp.sequence, rtp.timestamp, arrived);
                        if let Some(p) = &playout {
                            if stream_audio_ssrc == Some(rtp.ssrc) && dave.admits(owner) {
                                stream_audio_packets += 1;
                                stream_audio_bytes += rtp.payload.len() as u64;
                                match dave.decrypt(owner, davey::MediaType::AUDIO, &rtp.payload) {
                                    Ok(opus) => {
                                        let _ = p.push_stream_packet_for(
                                            stream_gen,
                                            owner,
                                            rtp.ssrc,
                                            rtp.sequence,
                                            rtp.timestamp,
                                            &opus,
                                        );
                                    }
                                    Err(_) => decryption_failures += 1,
                                }
                            }
                        } else {
                            let Some(user) = mixer.user(rtp.ssrc) else { continue };
                            if !dave.admits(user) {
                                continue;
                            }
                            let Ok(opus) = dave.decrypt(user, davey::MediaType::AUDIO, &rtp.payload) else {
                                decryption_failures += 1;
                                continue;
                            };
                            mixer.push(rtp.ssrc, rtp.sequence, rtp.timestamp, &opus);
                        }
                    }
                    pt if codecs.accepts_payload_type(pt) => {
                        if dave.media_secure() || !dave.unencrypted() {
                            tally[2] += 1;
                            let now = arrived;
                            receivers.push(rtp, now);
                            if dave.media_secure() {
                                tally[3] += receive::hand_over(&mut receivers, &mut decoders, &mut dave, now);
                                // NACK for a hole and PLI for a lost chain go as soon as they are due, not on the tick.
                                if let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                                    for (header, body) in receivers.feedback(ssrc, now) {
                                        // Feedback is best effort: a transient UDP error never kills the stream.
                                        if let Ok(wire) = crypto.seal_rtcp(&header, &body) {
                                            udp_failures.send_best_effort(socket, &wire);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => receivers.refuse_payload_type(),
                }
            },
            event = async {
                match ws.as_mut() {
                    Some(sock) => sock.next().await,
                    None => std::future::pending().await,
                }
            } => {
                let event = match event {
                    Some(Ok(Message::Close(frame))) => {
                        let (code, reason_len) = frame.as_ref().map_or((u16::from(CloseCode::Status), 0usize), |f| {
                            (u16::from(f.code), f.reason.len())
                        });
                        log_ws_close("stream", &diag_host, diag_port, connect_started.elapsed().as_millis() as u64, code, reason_len);
                        if transport.is_some() && close_code_is_resumable(code) {
                            ws = None;
                            reconnect = Some("Stream socket closed; resuming");
                            continue;
                        }
                        return Ok(if code == CLOSE_DISCONNECTED {
                            DisconnectReason::Kicked
                        } else {
                            DisconnectReason::Closed(code)
                        });
                    }
                    Some(Ok(message)) => message,
                    Some(Err(err)) => {
                        log_ws_stage_err(
                            "stream",
                            "ws_close",
                            &diag_host,
                            diag_port,
                            connect_started.elapsed().as_millis() as u64,
                            &sanitized_ws_error(&err),
                        );
                        ws = None;
                        reconnect = Some("Stream voice socket failed");
                        continue;
                    }
                    _ => {
                        log_ws_close("stream", &diag_host, diag_port, connect_started.elapsed().as_millis() as u64, u16::from(CloseCode::Abnormal), 0);
                        ws = None;
                        reconnect = Some("Stream voice socket failed");
                        continue;
                    }
                };
                if signal_window.elapsed() > Duration::from_secs(1) {
                    signal_window = Instant::now();
                    signal_count = 0;
                }
                signal_count += 1;
                if signal_count > 256 {
                    return Err("Stream signaling exceeded the bounded processing rate");
                }
                match event {
                    Message::Text(body) => {
                        let mut message = signal::parse_text(&body)?;
                        if let Some(seq) = message.seq {
                            seq_ack = seq;
                        }
                        let data = &mut message.d;
                        debug!(op = message.raw_op, "stream signaling op received");
                        match message.op {
                            Some(VoiceOp::Hello) => {
                                if heartbeat_ms.is_some() {
                                    return Err("Invalid voice heartbeat negotiation");
                                }
                                let hello = signal::hello(data)?;
                                heartbeat_ms = Some(hello.interval_ms);
                                server_version = hello.version;
                                heartbeat_at = Instant::now();
                                log_ws_stage_ok(
                                    "stream",
                                    "op8_hello",
                                    &diag_host,
                                    diag_port,
                                    connect_started.elapsed().as_millis() as u64,
                                    tls_version,
                                );
                            }
                            Some(VoiceOp::HeartbeatAck) => {
                                if signal::acknowledges(awaiting_ack, 0, data["t"].as_u64()) {
                                    if !udp_ping.answers(Instant::now()) {
                                        ping_ms = Some(heartbeat_sent.elapsed().as_millis() as u64);
                                    }
                                    awaiting_ack = None;
                                    last_healthy_at = Instant::now();
                                    if !resuming {
                                        resume_attempts = 0;
                                    }
                                }
                            }
                            Some(VoiceOp::Ready) => {
                                if udp.is_some() {
                                    return Err("Unexpected stream transport replacement");
                                }
                                let ready = signal::ready(data)?;
                                if !rtp::public_ip(ready.ip) {
                                    return Err("Voice server advertised a nonpublic address");
                                }
                                log_ws_stage_ok(
                                    "stream",
                                    "op2_ready",
                                    &diag_host,
                                    diag_port,
                                    connect_started.elapsed().as_millis() as u64,
                                    None,
                                );
                                ssrc = ready.ssrc;
                                video_ssrc = ready.video_ssrc;
                                rtx_ssrc = ready.rtx_ssrc;
                                remote_wants.reset();
                                mode = Some(ready.mode);
                                if server_version >= 6 {
                                    text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::backend_version()).await?;
                                }
                                let peer = SocketAddr::new(ready.ip, ready.port);
                                let socket = UdpSocket::bind(if ready.ip.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })
                                    .await
                                    .map_err(|_| "Could not bind stream UDP socket")?;
                                crate::session::tune_udp_socket(&socket);
                                socket
                                    .connect(peer)
                                    .await
                                    .map_err(|_| "Could not connect stream UDP socket")?;
                                let _ = socket.try_send(&rtp::discovery_request(ssrc));
                                udp_peer = Some(peer);
                                qos_flow = None;
                                qos_wanted = None;
                                udp = Some(socket);
                                sync_stream_qos(
                                    udp.as_ref(),
                                    &mut qos_flow,
                                    &mut qos_wanted,
                                    crate::prefs().qos(),
                                );
                                discovering = true;
                                discovery_started = Instant::now();
                                discovery_retry_at = discovery_started + discovery_retry(Duration::ZERO);
                                discovery_deadline = discovery_started + DISCOVERY_TIMEOUT;
                            }
                            Some(VoiceOp::SelectProtocolAck) => {
                                if transport.is_some() || udp.is_none() || discovering {
                                    return Err("Unexpected stream session description");
                                }
                                let mode = mode.ok_or("Unexpected stream session description")?;
                                if overrides.keyframe_interval_ms.is_none()
                                    && let Some(interval) = signal::keyframe_interval(data)
                                {
                                    keyframe_interval = interval;
                                    debug!(interval, "stream keyframe interval");
                                }
                                media_session_id = data["media_session_id"].as_str().map(str::to_owned);
                                let dave_version = signal::dave_version(&data["dave_protocol_version"]);
                                if dave_version.is_none() {
                                    return Ok(refuse(&mut ws, close::DAVE_INVALID_MESSAGE, "op 4 dave_protocol_version").await);
                                }
                                if !signal::dave_version_allowed(DaveAt::Init, dave_version, stage) {
                                    return Ok(refuse(&mut ws, close::DAVE_DOWNGRADE_REFUSED, DaveAt::Init.as_str()).await);
                                }
                                let key = signal::session_description(data, mode)?;
                                transport = Some(Transport::with_codecs(
                                    mode,
                                    &key,
                                    codecs.payload_types(),
                                ));
                                if sending && let Some(selected) = signal::video_codec(data) {
                                    if let Some(entry) =
                                        codecs.entry_for(selected).filter(|e| e.encode)
                                    {
                                        if active_outbound_codec != selected {
                                            info!(
                                                from = active_outbound_codec.wire_name(),
                                                to = selected.wire_name(),
                                                payload_type = entry.payload_type,
                                                "stream outbound video codec selected by server"
                                            );
                                            active_outbound_codec = selected;
                                            if selected != VideoCodec::H264 {
                                                _clip_guard = None;
                                            }
                                            if let Some(sender) = sender.as_mut() {
                                                sender.set_codec(
                                                    selected,
                                                    entry.payload_type,
                                                    entry.rtx_payload_type,
                                                );
                                            }
                                            if let Some(capture) = &capture {
                                                capture.set_codec(selected);
                                            }
                                            while frames.try_recv().is_ok() {}
                                            awaiting_keyframe = true;
                                            sent_keyframe = false;
                                        }
                                    } else {
                                        debug!(
                                            requested = selected.wire_name(),
                                            active = active_outbound_codec.wire_name(),
                                            "ignoring unsupported outbound video codec selection"
                                        );
                                    }
                                }
                                secured_at = Some(Instant::now());
                                last_healthy_at = Instant::now();
                                log_ws_stage_ok(
                                    "stream",
                                    "op4_session_description",
                                    &diag_host,
                                    diag_port,
                                    connect_started.elapsed().as_millis() as u64,
                                    tls_version,
                                );
                                text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::speaking_flags(0, ssrc)).await?;
                                if dave_version == Some(0) {
                                    debug!("stream at DAVE protocol version 0: media is not end-to-end encrypted");
                                    dave.start_unencrypted();
                                    stage_switch.note_unencrypted(&dave);
                                } else {
                                    send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Binary(dave.key_package()?.into())).await?;
                                }
                                if !sending && hub.has_sink() {
                                    text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::media_sink_wants(100)).await?;
                                    sink_wants_at = Instant::now() + SINK_WANTS_INTERVAL;
                                }
                            }
                            Some(VoiceOp::SessionUpdate) => {
                                if overrides.keyframe_interval_ms.is_none()
                                    && let Some(interval) = signal::keyframe_interval(data)
                                {
                                    keyframe_interval = interval;
                                    if let Some(sender) = sender.as_mut() {
                                        sender.set_keyframe_interval(interval);
                                    }
                                    debug!(interval, "stream keyframe interval");
                                }
                                if sending && let Some(selected) = signal::video_codec(data) {
                                    if let Some(entry) =
                                        codecs.entry_for(selected).filter(|e| e.encode)
                                    {
                                        if active_outbound_codec != selected {
                                            info!(
                                                from = active_outbound_codec.wire_name(),
                                                to = selected.wire_name(),
                                                payload_type = entry.payload_type,
                                                "stream outbound video codec updated by server"
                                            );
                                            active_outbound_codec = selected;
                                            if selected != VideoCodec::H264 {
                                                _clip_guard = None;
                                            }
                                            if let Some(sender) = sender.as_mut() {
                                                sender.set_codec(
                                                    selected,
                                                    entry.payload_type,
                                                    entry.rtx_payload_type,
                                                );
                                            }
                                            if let Some(capture) = &capture {
                                                capture.set_codec(selected);
                                            }
                                            while frames.try_recv().is_ok() {}
                                            awaiting_keyframe = true;
                                            sent_keyframe = false;
                                        }
                                    } else {
                                        debug!(
                                            requested = selected.wire_name(),
                                            active = active_outbound_codec.wire_name(),
                                            "ignoring unsupported outbound video codec update"
                                        );
                                    }
                                }
                            }
                            Some(VoiceOp::Speaking) => {
                                // The owner's audio source (stream audio).
                                let user = signal::id(data, "user_id")?;
                                if !sending && user == owner && dave.admits(user) {
                                    let value = u32::try_from(signal::number(data, "ssrc")?).map_err(|_| "Invalid voice SSRC")?;
                                    if value != 0 {
                                        stream_audio_ssrc = Some(value);
                                        if let Some(p) = &playout {
                                            let _ = p.announce_stream_for(stream_gen, owner, value, hub.stream_volume(owner));
                                        } else if let Err(error) = mixer.announce(user, value) {
                                            warn!(error, "stream voice source refused");
                                        }
                                    }
                                }
                            }
                            Some(VoiceOp::Video) => {
                                let remote = signal::remote_video(data)?;
                                if !sending && remote.user == owner {
                                    let _ = events.send(StreamEvent::Video);
                                    if let Some((height, fps)) = remote.quality {
                                        let _ = events.send(StreamEvent::Quality { height, fps });
                                    }
                                    if remote.audio_ssrc != 0 && dave.admits(remote.user) {
                                        stream_audio_ssrc = Some(remote.audio_ssrc);
                                        if let Some(p) = &playout {
                                            let _ = p.announce_stream_for(stream_gen, owner, remote.audio_ssrc, hub.stream_volume(owner));
                                        } else if let Err(error) = mixer.announce(remote.user, remote.audio_ssrc) {
                                            warn!(error, "stream voice source refused");
                                        }
                                    }
                                    let before = receivers.source_of(remote.user);
                                    let streams = remote
                                        .streams
                                        .iter()
                                        .map(|s| format!("{}/{}/q{}{}", s.ssrc, s.rtx_ssrc, s.quality, if s.active { "" } else { "/off" }))
                                        .collect::<Vec<_>>()
                                        .join(",");
                                    debug!(
                                        video_ssrc = remote.video.map_or(0, |(video, _)| video),
                                        rtx_ssrc = remote.video.map_or(0, |(_, rtx)| rtx),
                                        previous_video_ssrc = before.map_or(0, |(video, ..)| video),
                                        previous_rtx_ssrc = before.map_or(0, |(_, rtx, ..)| rtx),
                                        codec = before.and_then(|(.., codec, _)| codec).map_or("none", VideoCodec::wire_name),
                                        payload_type = before.map_or(0, |(.., pt)| pt),
                                        rtx_payload_type = before
                                            .and_then(|(.., codec, _)| codec)
                                            .and_then(|codec| codecs.entry_for(codec))
                                            .map_or(0, |entry| entry.rtx_payload_type),
                                        height = remote.quality.and_then(|(height, _)| height).unwrap_or(0),
                                        fps = remote.quality.map_or(0, |(_, fps)| fps),
                                        streams = %streams,
                                        "stream op 12 announced the video source"
                                    );
                                    match remote.video {
                                        Some((video, rtx)) => {
                                            receivers.announce(remote.user, video, rtx)?;
                                            debug!("stream video source announced");
                                        }
                                        None => {
                                            receivers.remove(remote.user);
                                            decoders.remove(remote.user);
                                        }
                                    }
                                }
                            }
                            Some(VoiceOp::ClientConnect) => {
                                let ids = signal::client_connect(data, dave.unencrypted())?;
                                for user in &ids {
                                    if *user != own {
                                        clients.insert(*user);
                                    }
                                }
                                let _ = events.send(StreamEvent::Participants { count: clients.len() });
                                let was_ready = dave.ready;
                                if dave.connect(&ids)? {
                                    if was_ready {
                                        dave.ready = true;
                                    } else {
                                        deadline = Some(Instant::now() + NEGOTIATION);
                                    }
                                }
                                // A new viewer needs a keyframe to start from.
                                if let Some(sender) = sender.as_mut() {
                                    sender.expect_recovery();
                                }
                                if let Some(capture) = &capture {
                                    send_watch.forced(Force::NewViewer);
                                    capture.force_keyframe();
                                }
                            }
                            Some(VoiceOp::ClientDisconnect) => {
                                let user = signal::id(data, "user_id")?;
                                if let Some(p) = &playout {
                                    if user == owner {
                                        let _ = p.remove_stream_for(stream_gen, owner);
                                        stream_audio_ssrc = None;
                                    }
                                } else {
                                    mixer.remove(user);
                                }
                                if clients.remove(&user) {
                                    let _ = events.send(StreamEvent::Participants { count: clients.len() });
                                    if sending && clients.is_empty() {
                                        remote_wants.reset();
                                    }
                                }
                                if !sending && user == owner {
                                    receivers.remove(user);
                                    decoders.remove(user);
                                }
                                let was_group_member = dave.is_group_member(user);
                                let was_ready = dave.ready;
                                if dave.disconnect(user)? {
                                    if was_ready {
                                        // Keep the epoch-N MLS group intact until the SFU commits removal (including 2 -> 1).
                                        dave.ready = true;
                                        if dave.settled() && !resuming {
                                            deadline = None;
                                        }
                                    } else if was_group_member {
                                        deadline = Some(Instant::now() + RENEGOTIATION);
                                    }
                                }
                            }
                            Some(VoiceOp::DavePrepareTransition) => {
                                let version = signal::dave_version(&data["protocol_version"]);
                                if version.is_none() || signal::dave_version(&data["transition_id"]).is_none() {
                                    return Ok(refuse(&mut ws, close::DAVE_INVALID_MESSAGE, "op 21").await);
                                }
                                if !signal::dave_version_allowed(DaveAt::Transition, version, stage) {
                                    return Ok(refuse(&mut ws, close::DAVE_DOWNGRADE_REFUSED, DaveAt::Transition.as_str()).await);
                                }
                                let id = signal::transition(data)?;
                                info!(transition = id, protocol = ?version, "stream DAVE protocol transition prepared");
                                let now = Instant::now();
                                let mut media = StreamSwitchMedia {
                                    sender: &mut sender,
                                    frames: &mut frames,
                                    awaiting_keyframe: &mut awaiting_keyframe,
                                    sent_keyframe: &mut sent_keyframe,
                                    live_announced: &mut live_announced,
                                    pending_audio: &mut pending_audio,
                                    sound: &mut sound,
                                    playout: playout.as_deref(),
                                    was_watch_active: &mut was_watch_active,
                                    stream_gen,
                                    owner,
                                    mixer: &mut mixer,
                                    hub: &hub,
                                    audio_clock: &mut audio_clock,
                                    receivers: &mut receivers,
                                    decoders: &mut decoders,
                                };
                                let effect = apply_stream_prepare_transition(
                                    &mut stage_switch,
                                    &mut dave,
                                    id,
                                    StreamTransitionState {
                                        resuming,
                                        deadline: &mut deadline,
                                        now,
                                    },
                                    &mut media,
                                )?;
                                if effect.force_keyframe && let Some(capture) = &capture {
                                    capture.hold(false);
                                    send_watch.forced(Force::DaveEpoch);
                                    capture.force_keyframe();
                                }
                                if effect.send_pli && !sending && let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                                    for (header, body) in receivers.feedback(ssrc, now) {
                                        if let Ok(wire) = crypto.seal_rtcp(&header, &body) {
                                            udp_failures.send_best_effort(socket, &wire);
                                        }
                                    }
                                }
                                if effect.send_ready {
                                    text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::transition_ready(id)).await?;
                                }
                            }
                            Some(VoiceOp::DaveExecuteTransition) => {
                                let id = signal::transition(data)?;
                                let now = Instant::now();
                                let mut media = StreamSwitchMedia {
                                    sender: &mut sender,
                                    frames: &mut frames,
                                    awaiting_keyframe: &mut awaiting_keyframe,
                                    sent_keyframe: &mut sent_keyframe,
                                    live_announced: &mut live_announced,
                                    pending_audio: &mut pending_audio,
                                    sound: &mut sound,
                                    playout: playout.as_deref(),
                                    was_watch_active: &mut was_watch_active,
                                    stream_gen,
                                    owner,
                                    mixer: &mut mixer,
                                    hub: &hub,
                                    audio_clock: &mut audio_clock,
                                    receivers: &mut receivers,
                                    decoders: &mut decoders,
                                };
                                let effect = apply_stream_execute_transition(
                                    &mut stage_switch,
                                    &mut dave,
                                    id,
                                    StreamTransitionState {
                                        resuming,
                                        deadline: &mut deadline,
                                        now,
                                    },
                                    &mut media,
                                )?;
                                info!(transition = id, ok = effect.executed_ok, ready = dave.ready, "stream DAVE transition executed");
                                if effect.force_keyframe && let Some(capture) = &capture {
                                    capture.hold(false);
                                    send_watch.forced(Force::DaveEpoch);
                                    capture.force_keyframe();
                                }
                                if effect.send_pli && !sending && let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                                    for (header, body) in receivers.feedback(ssrc, now) {
                                        if let Ok(wire) = crypto.seal_rtcp(&header, &body) {
                                            udp_failures.send_best_effort(socket, &wire);
                                        }
                                    }
                                }
                                if effect.reset_invalid {
                                    if id != 0 {
                                        text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::invalid_commit_welcome(id)).await?;
                                    }
                                    send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Binary(dave.key_package()?.into())).await?;
                                }
                            }
                            Some(VoiceOp::DavePrepareEpoch) => {
                                let version = signal::dave_version(&data["protocol_version"]);
                                if version.is_none() || data["epoch"].as_u64().is_none() {
                                    return Ok(refuse(&mut ws, close::DAVE_INVALID_MESSAGE, "op 24").await);
                                }
                                if !signal::dave_version_allowed(DaveAt::Epoch, version, stage) {
                                    return Ok(refuse(&mut ws, close::DAVE_DOWNGRADE_REFUSED, DaveAt::Epoch.as_str()).await);
                                }
                                if signal::number(data, "epoch")? == 1 {
                                    let mut media = StreamSwitchMedia {
                                        sender: &mut sender,
                                        frames: &mut frames,
                                        awaiting_keyframe: &mut awaiting_keyframe,
                                        sent_keyframe: &mut sent_keyframe,
                                        live_announced: &mut live_announced,
                                        pending_audio: &mut pending_audio,
                                        sound: &mut sound,
                                        playout: playout.as_deref(),
                                        was_watch_active: &mut was_watch_active,
                                        stream_gen,
                                        owner,
                                        mixer: &mut mixer,
                                        hub: &hub,
                                        audio_clock: &mut audio_clock,
                                        receivers: &mut receivers,
                                        decoders: &mut decoders,
                                    };
                                    let _ = apply_stream_prepare_epoch(
                                        &mut stage_switch,
                                        &mut dave,
                                        &mut deadline,
                                        Instant::now(),
                                        &mut media,
                                    )?;
                                    send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Binary(dave.key_package()?.into())).await?;
                                }
                            }
                            Some(VoiceOp::Resumed) => {
                                if !resuming {
                                    return Err("Unexpected stream resumption");
                                }
                                // `handleResumed` (`921747.js`): reset resume backoff and restore signaling cleanly.
                                resuming = false;
                                resume_attempts = 0;
                                last_healthy_at = Instant::now();
                                if dave.settled() || dave.waiting {
                                    deadline = None;
                                }
                                text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::speaking_flags(if audio_speaking { 2 } else { 0 }, ssrc)).await?;
                            }
                            Some(VoiceOp::MediaSinkWants) => {
                                if sending {
                                    remote_wants.observe(data, std::time::Instant::now());
                                    debug!(
                                        active = remote_wants.state().active,
                                        "stream remote media sink wants updated"
                                    );
                                }
                            }
                            _ => debug!(op = message.raw_op, "stream signaling op ignored"),
                        }
                    }
                    Message::Binary(bytes) => {
                        let Ok(frame) = signal::parse_binary(&bytes) else {
                            return Ok(refuse(&mut ws, close::DAVE_INVALID_MESSAGE, "binary frame shorter than its header").await);
                        };
                        debug!(op = frame.op, "stream binary op received");
                        seq_ack = i64::from(frame.seq);
                        match frame.op {
                            op if op == VoiceOp::MlsExternalSender as u8 => dave
                                .session
                                .set_external_sender(frame.payload)
                                .map_err(|_| "DAVE external sender validation failed")?,
                            op if op == VoiceOp::MlsProposals as u8 => {
                                match dave.proposals(frame.payload) {
                                    Ok(Some(response)) => {
                                        send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Binary(response.into())).await?;
                                    }
                                    Ok(None) => {}
                                    Err(_) => {
                                        dave.reset()?;
                                        deadline = Some(Instant::now() + RENEGOTIATION);
                                        send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Binary(dave.key_package()?.into())).await?;
                                    }
                                }
                            }
                            op if op == VoiceOp::MlsPrepareCommitTransition as u8 || op == VoiceOp::MlsWelcome as u8 => {
                                match dave.group_changed(op, frame.payload) {
                                    Ok(None) => {
                                        debug!(op, "stream DAVE commit ignored while awaiting welcome");
                                        if !dave.settled() {
                                            deadline.get_or_insert_with(|| Instant::now() + RENEGOTIATION);
                                        }
                                    }
                                    Ok(Some(id)) => {
                                        info!(op, transition = id, epochs = dave.epochs(), ready = dave.ready, "stream DAVE group changed");
                                        if id != 0 {
                                            text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::transition_ready(id)).await?;
                                        }
                                        let now = Instant::now();
                                        if dave.settled() {
                                            if !resuming {
                                                deadline = None;
                                            }
                                        } else {
                                            deadline = Some(now + RENEGOTIATION);
                                        }
                                        let mut media = StreamSwitchMedia {
                                            sender: &mut sender,
                                            frames: &mut frames,
                                            awaiting_keyframe: &mut awaiting_keyframe,
                                            sent_keyframe: &mut sent_keyframe,
                                            live_announced: &mut live_announced,
                                            pending_audio: &mut pending_audio,
                                            sound: &mut sound,
                                            playout: playout.as_deref(),
                                            was_watch_active: &mut was_watch_active,
                                            stream_gen,
                                            owner,
                                            mixer: &mut mixer,
                                            hub: &hub,
                                            audio_clock: &mut audio_clock,
                                            receivers: &mut receivers,
                                            decoders: &mut decoders,
                                        };
                                        if stage_switch.finish(&dave, &mut media) {
                                            if dave.media_secure() {
                                                if let Some(capture) = &capture {
                                                    capture.hold(false);
                                                    send_watch.forced(Force::DaveEpoch);
                                                    capture.force_keyframe();
                                                }
                                                if !sending && let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                                                    for (header, body) in receivers.feedback(ssrc, now) {
                                                        if let Ok(wire) = crypto.seal_rtcp(&header, &body) {
                                                            udp_failures.send_best_effort(socket, &wire);
                                                        }
                                                    }
                                                }
                                            }
                                        } else if !dave.unencrypted() {
                                            // The epoch changed: pictures and audio of the old one are gone.
                                            if let Some(sender) = sender.as_mut() {
                                                sender.clear();
                                            }
                                            if let Some(capture) = &capture {
                                                send_watch.forced(Force::DaveEpoch);
                                                capture.force_keyframe();
                                            }
                                            if let Some(p) = &playout {
                                                let _ = p.clear_stream_for(stream_gen, owner);
                                            } else {
                                                mixer.clear();
                                            }
                                        }
                                    }
                                    Err(error) => {
                                        warn!(op, error, "stream DAVE group change refused; the session starts over");
                                        let [first, second, ..] = *frame.payload else {
                                            return Err("Truncated DAVE transition");
                                        };
                                        let id = u16::from_be_bytes([first, second]);
                                        text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::invalid_commit_welcome(id)).await?;
                                        dave.reset()?;
                                        send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Binary(dave.key_package()?.into())).await?;
                                        deadline = Some(Instant::now() + RENEGOTIATION);
                                        if !dave.unencrypted() {
                                            if let Some(sender) = sender.as_mut() {
                                                sender.clear();
                                            }
                                            if let Some(capture) = &capture {
                                                send_watch.forced(Force::DaveEpoch);
                                                capture.force_keyframe();
                                            }
                                            if let Some(p) = &playout {
                                                let _ = p.clear_stream_for(stream_gen, owner);
                                            } else {
                                                mixer.clear();
                                            }
                                        }
                                    }
                                }
                            }
                            op => debug!(op, "stream binary op ignored"),
                        }
                    }
                    Message::Ping(data) => send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Pong(data)).await?,
                    Message::Pong(_) => {}
                    Message::Close(_) => unreachable!("close frames handled before dispatch"),
                    Message::Frame(_) => return Err("Unsupported voice websocket frame"),
                }
            }
        }
    }
}

/// How far apart the live stream injects keyframes for the clip buffer while clipping is on: a clip's window starts on
/// the last keyframe at or before it, and the buffer drops nothing newer than the oldest keyframe a clip needs. The
/// screen encoder makes none of its own, so the stream asks for them. Ten seconds keeps clip cuts aligned cleanly for
/// 15–120 s buffers without flooding still screen shares with periodic IDR bursts every two seconds (which spike
/// queuing delay and overwrite crisp static text whenever bitrate dips).
const CLIP_KEYFRAME_INTERVAL: Duration = Duration::from_secs(10);

/// Whether the clip buffer needs a keyframe now: clipping records, the last keyframe left at least
/// [`CLIP_KEYFRAME_INTERVAL`] ago (or none did), and the last request for one is that old too.
fn clip_keyframe_due(
    recording: bool,
    since_keyframe: Option<Duration>,
    since_asked: Option<Duration>,
) -> bool {
    recording
        && since_keyframe.is_none_or(|since| since >= CLIP_KEYFRAME_INTERVAL)
        && since_asked.is_none_or(|since| since >= CLIP_KEYFRAME_INTERVAL)
}

/// Why the encoder was asked for a keyframe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Force {
    Viewer,
    NewViewer,
    Periodic,
    Recovery,
    Clip,
    Awaiting,
    Escalated,
    Unsecure,
    Secured,
    PacerRefused,
    PacerStalled,
    QueueFull,
    PictureError,
    DaveEpoch,
    UdpReconnect,
}

/// How long a stream may wait for a keyframe from its encoder before it warns and asks again. An encoder answers a
/// request within a few pictures.
const KEYFRAME_OVERDUE: Duration = Duration::from_secs(2);
/// How often an overdue keyframe is asked for again.
const KEYFRAME_ASK_AGAIN: Duration = Duration::from_secs(1);
/// Initial and maximum backoff intervals between repeated overdue-keyframe warnings.
const KEYFRAME_WARN_BACKOFF_INITIAL: Duration = Duration::from_secs(2);
const KEYFRAME_WARN_BACKOFF_MAX: Duration = Duration::from_secs(60);

/// What [`SendWatch::awaiting_action`] tells the sender loop to do on this tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AwaitingAction {
    ask: bool,
    warn: bool,
}

/// The sending side's keyframe bookkeeping between two tally lines: pictures the stream dropped and why, keyframe
/// requests to the encoder by cause, and how long the stream has been waiting for a keyframe.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct SendWatch {
    pictures: u64,
    dropped_awaiting: u64,
    dropped_unsecure: u64,
    pacer_refused: u64,
    pacer_stalls: u64,
    picture_errors: u64,
    queue_full: u64,
    forces: Vec<(Force, u64)>,
    awaiting_since: Option<Instant>,
    asked_again: Option<Instant>,
    warned: bool,
    last_warned: Option<Instant>,
    warn_interval: Duration,
}

impl SendWatch {
    fn forced(&mut self, force: Force) {
        match self.forces.iter_mut().find(|(known, _)| *known == force) {
            Some((_, count)) => *count += 1,
            None => self.forces.push((force, 1)),
        }
    }

    fn awaiting_ms(&self, now: Instant) -> u64 {
        self.awaiting_since.map_or(0, |since| {
            now.saturating_duration_since(since).as_millis() as u64
        })
    }

    /// Follows the stream's wait for a keyframe: asks the encoder every [`KEYFRAME_ASK_AGAIN`] after
    /// [`KEYFRAME_OVERDUE`], while backing off repeated warnings from [`KEYFRAME_WARN_BACKOFF_INITIAL`] up to
    /// [`KEYFRAME_WARN_BACKOFF_MAX`].
    fn awaiting_action(&mut self, awaiting: bool, now: Instant) -> AwaitingAction {
        if !awaiting {
            if let Some(since) = self.awaiting_since.take()
                && self.warned
            {
                info!(
                    waited_ms = now.saturating_duration_since(since).as_millis() as u64,
                    "stream keyframe arrived after an overdue wait"
                );
            }
            self.warned = false;
            self.asked_again = None;
            self.last_warned = None;
            self.warn_interval = Duration::ZERO;
            return AwaitingAction::default();
        }
        let since = *self.awaiting_since.get_or_insert(now);
        if now.saturating_duration_since(since) < KEYFRAME_OVERDUE
            || self
                .asked_again
                .is_some_and(|at| now.saturating_duration_since(at) < KEYFRAME_ASK_AGAIN)
        {
            return AwaitingAction::default();
        }
        self.asked_again = Some(now);
        let warn = match self.last_warned {
            None => {
                self.last_warned = Some(now);
                self.warn_interval = KEYFRAME_WARN_BACKOFF_INITIAL;
                true
            }
            Some(at) if now.saturating_duration_since(at) >= self.warn_interval => {
                self.last_warned = Some(now);
                self.warn_interval = self
                    .warn_interval
                    .saturating_mul(2)
                    .min(KEYFRAME_WARN_BACKOFF_MAX);
                true
            }
            Some(_) => false,
        };
        if warn {
            self.warned = true;
        }
        AwaitingAction { ask: true, warn }
    }

    /// Follows the stream's wait for a keyframe; true when the encoder should be asked again now.
    #[cfg(test)]
    fn awaiting(&mut self, awaiting: bool, now: Instant) -> bool {
        self.awaiting_action(awaiting, now).ask
    }

    /// The counts since the last call; the wait goes on.
    fn take(&mut self) -> Self {
        let mut counts = std::mem::take(self);
        self.awaiting_since = counts.awaiting_since.take();
        self.asked_again = counts.asked_again.take();
        self.warned = std::mem::take(&mut counts.warned);
        self.last_warned = counts.last_warned.take();
        self.warn_interval = std::mem::take(&mut counts.warn_interval);
        counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_shutdown_keeps_the_transport_thread_free_to_tick() {
        let (release, blocked) = std::sync::mpsc::channel();
        let mut stop =
            CaptureStop::start(move || blocked.recv_timeout(Duration::from_secs(5)).is_ok())
                .unwrap();
        let started = stop.started;
        assert_eq!(stop.finished(started + Duration::from_secs(3)), Ok(false));
        release.send(()).unwrap();
        while !stop.finished(Instant::now()).unwrap() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_stalled_capture_cannot_authorize_a_replacement() {
        let started = Instant::now();
        let (send, done) = tokio::sync::oneshot::channel();
        let mut stop = CaptureStop { started, done };
        for tick in 0..500 {
            assert_eq!(
                stop.finished(started + Duration::from_millis(10 * tick)),
                Ok(false)
            );
        }
        let error = stop.finished(started + CaptureStop::LIMIT).unwrap_err();
        assert!(ended_locally(&DisconnectReason::Failed(error)));
        drop(stop);
        assert!(send.send(true).is_err());
    }

    #[test]
    fn only_confirmed_shutdown_can_start_the_next_capture() {
        let started = Instant::now();
        for outcome in [Some(true), Some(false), None] {
            let (send, done) = tokio::sync::oneshot::channel();
            let mut stop = CaptureStop { started, done };
            assert_eq!(stop.finished(started), Ok(false));
            if let Some(result) = outcome {
                send.send(result).unwrap();
            } else {
                drop(send);
            }
            let expected = if outcome == Some(true) {
                Ok(true)
            } else {
                Err(SCREEN_CAPTURE_FAILED)
            };
            assert_eq!(stop.finished(started + Duration::from_secs(3)), expected);
        }
    }

    #[test]
    fn short_audio_gaps_do_not_add_up_to_a_permanent_delay() {
        let start = Instant::now();
        let seed = u32::MAX - 3 * SOUNDSHARE_FRAME;
        let mut clock = SoundshareClock::new(seed);
        let mut previous = clock.stamp(start, SOUNDSHARE_FRAME);
        // At 60 ms intervals one more 20 ms chunk is missing. Each
        // individual slip is below the threshold for adjusting the clock.
        for i in 1..=200 {
            let at = start + Duration::from_millis(i * 60);
            let stamp = clock.stamp(at, SOUNDSHARE_FRAME * 2);
            assert!(stamp.wrapping_sub(previous) >= SOUNDSHARE_FRAME);
            previous = clock.stamp(at, SOUNDSHARE_FRAME);
            assert_eq!(previous.wrapping_sub(stamp), SOUNDSHARE_FRAME);
            let expected = seed.wrapping_add(ticks(at.duration_since(start)));
            assert!(
                expected.wrapping_sub(previous) <= SOUNDSHARE_DRIFT,
                "accumulated lag at burst {i}: {} ticks",
                expected.wrapping_sub(previous)
            );
        }
        assert!(clock.take_tally().0 > 0);
    }

    #[test]
    fn a_late_audio_batch_keeps_all_samples_in_order_without_drift() {
        let start = Instant::now();
        let mut clock = SoundshareClock::new(0);
        let mut want = 0u32;
        for group in 0..120 {
            let now = start + Duration::from_millis(group * 100);
            for waiting in (1..=5).rev() {
                assert_eq!(clock.stamp(now, waiting * SOUNDSHARE_FRAME), want);
                want += SOUNDSHARE_FRAME;
            }
        }
        assert_eq!(clock.take_tally(), (0, 100));
    }

    #[test]
    fn windows_permission_errors_survive_the_capture_task_boundary() {
        assert_eq!(
            capture_start_error(&dc_media::Error::WindowsCaptureDenied),
            SCREEN_CAPTURE_DENIED
        );
        let unavailable = dc_media::Error::Unavailable("source unavailable".into());
        assert_eq!(capture_start_error(&unavailable), SCREEN_CAPTURE_FAILED);
        assert!(ended_locally(&DisconnectReason::Failed(
            SCREEN_CAPTURE_DENIED
        )));
    }

    #[test]
    fn a_closed_window_stops_quietly_but_failed_capture_is_a_local_error() {
        assert_eq!(capture_end_reason(true), DisconnectReason::Requested);
        let failure = capture_end_reason(false);
        assert_eq!(failure, DisconnectReason::Failed(SCREEN_CAPTURE_ENDED));
        assert!(ended_locally(&failure));
        assert!(ended_locally(&DisconnectReason::Failed(
            SCREEN_CAPTURE_FAILED
        )));
    }

    /// Steady sound, even sent in late bursts, keeps 20 ms steps; a pause moves the clock on by the time it lasted.
    #[test]
    fn the_soundshare_clock_follows_the_wall_clock_across_silence() {
        let start = Instant::now();
        let ms = |n: u64| start + Duration::from_millis(n);
        let mut clock = SoundshareClock::new(u32::MAX - 960);
        assert_eq!(clock.now(start), None);
        assert_eq!(clock.stamp(ms(0), 960), u32::MAX - 960);
        // A tick 70 ms late finds three frames and a part waiting: still one step each, wrapping.
        let late: Vec<u32> = (0..3u32)
            .map(|n| clock.stamp(ms(70), 960 * (3 - n) + 480))
            .collect();
        assert_eq!(late, [u32::MAX - 960 + 960, 959, 1919]);
        // One second of silence, then sound again: the frame is stamped where the second put it.
        let resumed = clock.stamp(ms(1070), 960);
        assert_eq!(resumed, 1919 + 960 + 48_000 - 960);
        assert_eq!(resumed % 960, 1919 % 960, "whole frames");
        // A report follows the wall clock, including the 10 ms partial frame
        // left over from the burst. The packet itself stays on its 20 ms grid.
        assert_eq!(clock.now(ms(1150)), Some(u32::MAX.wrapping_add(1150 * 48)));
        // A clock ahead of the sound (a burst of backlog) never runs backwards.
        let next = clock.stamp(ms(1150), 960 * 20);
        assert_eq!(next, resumed + 960);
        assert_eq!(clock.take_tally(), (1, 1000), "one pause, a second long");
        assert_eq!(clock.take_tally(), (0, 0));
    }

    #[test]
    fn keyframes_are_asked_for_the_clip_buffer_only_while_clipping_and_at_most_every_ten_seconds() {
        let s = Duration::from_secs;
        let ms = Duration::from_millis;
        // Clipping off: the screen encoder's own keyframes (on request only) are all there is.
        assert!(!clip_keyframe_due(false, Some(s(30)), None));
        // Clipping on: a keyframe ten seconds after the last, and none before.
        assert!(clip_keyframe_due(true, Some(s(10)), None));
        assert!(!clip_keyframe_due(true, Some(ms(9_999)), None));
        assert!(clip_keyframe_due(true, None, None));
        // Asked already: not again on every tick while the encoder makes it.
        assert!(!clip_keyframe_due(true, Some(ms(10_100)), Some(ms(100))));
        assert!(!clip_keyframe_due(true, Some(s(20)), Some(ms(9_999))));
        assert!(clip_keyframe_due(true, Some(s(20)), Some(s(10))));
    }

    #[test]
    fn an_overdue_keyframe_is_asked_for_again_every_second_and_counted_by_cause() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut watch = SendWatch::default();
        assert!(!watch.awaiting(true, at(0)));
        assert!(!watch.awaiting(true, at(1_900)));
        assert!(watch.awaiting(true, at(2_000)), "overdue at two seconds");
        assert!(!watch.awaiting(true, at(2_500)));
        assert!(watch.awaiting(true, at(3_000)), "and again a second later");
        assert_eq!(watch.awaiting_ms(at(3_000)), 3_000);
        watch.forced(Force::Viewer);
        watch.forced(Force::Viewer);
        watch.forced(Force::Escalated);
        watch.dropped_awaiting = 7;
        let counts = watch.take();
        assert_eq!(
            counts.forces,
            vec![(Force::Viewer, 2), (Force::Escalated, 1)]
        );
        assert_eq!(counts.dropped_awaiting, 7);
        assert_eq!(watch.dropped_awaiting, 0, "counts start over");
        assert_eq!(
            watch.awaiting_ms(at(3_500)),
            3_500,
            "the wait goes on across tally lines"
        );
        assert!(!watch.awaiting(false, at(3_600)));
        assert_eq!(watch.awaiting_ms(at(4_000)), 0);
        assert!(
            !watch.awaiting(true, at(4_000)),
            "a new wait starts from zero"
        );
    }

    #[test]
    fn overdue_keyframe_warning_backs_off_across_minutes_and_resets_after_keyframe() {
        let start = Instant::now();
        let at_s = |secs: u64| start + Duration::from_secs(secs);
        let mut watch = SendWatch::default();
        let mut warn_times = Vec::new();
        let mut ask_count = 0usize;
        for sec in 0..=180 {
            let action = watch.awaiting_action(true, at_s(sec));
            if action.ask {
                ask_count += 1;
            }
            if action.warn {
                warn_times.push(sec);
            }
            // Tally drains every 5 seconds must not reset warning backoff.
            if sec > 0 && sec % 5 == 0 {
                let _ = watch.take();
            }
        }
        // Still asks the encoder every second after the initial 2s grace,
        // while warnings back off exponentially (2, 4, 8, 16, 32, 64, 124).
        assert_eq!(ask_count, 179);
        assert_eq!(warn_times, vec![2, 4, 8, 16, 32, 64, 124]);

        // Once a keyframe arrives, a subsequent stall starts fresh at +2s again.
        assert_eq!(watch.awaiting_action(false, at_s(181)), AwaitingAction::default());
        assert_eq!(watch.awaiting_action(true, at_s(182)), AwaitingAction::default());
        assert_eq!(
            watch.awaiting_action(true, at_s(184)),
            AwaitingAction { ask: true, warn: true }
        );
    }

    #[test]
    fn thumbnails_fit_512_by_288_and_are_jpeg() {
        let wide = dc_media::Picture::rgba(1920, 1080, vec![200; 1920 * 1080 * 4]).unwrap();
        let jpeg = jpeg_thumbnail(&wide).unwrap();
        assert_eq!(&jpeg[..3], &[0xff, 0xd8, 0xff], "JPEG start of image");
        let decoded = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (512, 288));
        // A tall picture is limited by the height; a small one is not enlarged.
        let tall = dc_media::Picture::rgba(100, 400, vec![9; 100 * 400 * 4]).unwrap();
        let decoded = image::load_from_memory(&jpeg_thumbnail(&tall).unwrap()).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (72, 288));
        let small = dc_media::Picture::rgba(64, 48, vec![9; 64 * 48 * 4]).unwrap();
        let decoded = image::load_from_memory(&jpeg_thumbnail(&small).unwrap()).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (64, 48));
    }

    #[test]
    fn limits_follow_the_source() {
        let source = StreamSource::Synthetic {
            width: 320,
            height: 180,
            fps: 15,
            bitrate: 500_000,
        };
        assert_eq!(
            source.limits(),
            Limits {
                bitrate: 500_000,
                framerate: 15,
                width: 320,
                height: 180,
                resolution: Some((320, 180)),
            }
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn concealment_discards_packets_already_in_the_pacer() {
        let now = Instant::now();
        let mut sender = VideoSender::new(10, 11, 500_000, CALL_START_BITRATE, 9_000_000);
        sender.set_probing(false);
        let mut crypto = Transport::new(Mode::Aes256GcmRtpSize, &[3; 32]);
        let mut epoch = 0;
        let picture = [0, 0, 0, 1, 0x65, 1, 2, 3];

        assert!(sender.offer_plain(&picture, 100, true, now).unwrap());
        assert!(!sender.idle());
        assert!(sync_capture_epoch(&mut epoch, 1, Some(&mut sender)));
        assert_eq!(epoch, 1);
        assert!(sender.idle());
        sender
            .flush(now, &mut crypto, |_| {
                panic!("sent a packet from the concealed epoch")
            })
            .unwrap();

        assert!(sender.offer_plain(&picture, 200, true, now).unwrap());
        assert!(!sync_capture_epoch(&mut epoch, 1, Some(&mut sender)));
        assert!(!sender.idle());
    }

    #[test]
    fn stream_round_trip_prefers_video_and_falls_back_to_audio_ssrc() {
        let start = Instant::now();
        let mut tracker = crate::outbound_loss::OutboundLossTracker::default();
        let audio_ssrc = 1001;
        let video_ssrc = 1002;
        assert_eq!(
            stream_round_trip(&tracker, video_ssrc, audio_ssrc, start),
            None
        );

        // Before video RR arrives, audio SR/RR on the same transport supplies RTT.
        tracker.record_sender_report(audio_ssrc, 0x0001_0000, start);
        let at_audio_rr = start + Duration::from_millis(80);
        tracker.observe_report_block(
            rtp::OutboundReportBlock {
                sender_ssrc: 0,
                ssrc: audio_ssrc,
                fraction_lost: 0,
                cumulative_lost: 0,
                highest_seq: 1,
                jitter: 0,
                last_sender_report: 0x0001_0000,
                delay: 0,
            },
            at_audio_rr,
        );
        assert_eq!(
            stream_round_trip(&tracker, video_ssrc, audio_ssrc, at_audio_rr),
            Some(Duration::from_millis(80))
        );

        // Once video RR arrives, video RTT takes precedence over audio RTT.
        tracker.record_sender_report(video_ssrc, 0x0002_0000, at_audio_rr);
        let at_video_rr = at_audio_rr + Duration::from_millis(45);
        tracker.observe_report_block(
            rtp::OutboundReportBlock {
                sender_ssrc: 0,
                ssrc: video_ssrc,
                fraction_lost: 0,
                cumulative_lost: 0,
                highest_seq: 1,
                jitter: 0,
                last_sender_report: 0x0002_0000,
                delay: 0,
            },
            at_video_rr,
        );
        assert_eq!(
            stream_round_trip(&tracker, video_ssrc, audio_ssrc, at_video_rr),
            Some(Duration::from_millis(45))
        );

        // If video RTT expires while audio RTT is refreshed, audio RTT covers the gap.
        let later = at_video_rr + Duration::from_secs(6);
        tracker.record_sender_report(audio_ssrc, 0x0003_0000, later);
        let at_audio_refresh = later + Duration::from_millis(62);
        tracker.observe_report_block(
            rtp::OutboundReportBlock {
                sender_ssrc: 0,
                ssrc: audio_ssrc,
                fraction_lost: 0,
                cumulative_lost: 0,
                highest_seq: 2,
                jitter: 0,
                last_sender_report: 0x0003_0000,
                delay: 0,
            },
            at_audio_refresh,
        );
        assert_eq!(
            stream_round_trip(&tracker, video_ssrc, audio_ssrc, at_audio_refresh),
            Some(Duration::from_millis(62))
        );
    }

    #[test]
    fn sync_stream_qos_defers_until_udp_socket_exists() {
        let mut flow = None;
        let mut wanted = None;
        sync_stream_qos(None, &mut flow, &mut wanted, true);
        assert_eq!(wanted, None);
        assert!(flow.is_none());
        sync_stream_qos(None, &mut flow, &mut wanted, false);
        assert_eq!(wanted, None);
        assert!(flow.is_none());
    }

    #[test]
    fn ignored_commit_without_welcome_keeps_stream_deadline_armed_during_stage_upgrade() {
        let mut dave = Dave::new(2, 9).unwrap();
        dave.start_unencrypted();
        let mut deadline = Some(Instant::now() + RENEGOTIATION);

        // Initial unencrypted stage stream settles and clears its deadline.
        update_stream_negotiation_state(&dave, true, false, &mut deadline);
        assert!(deadline.is_none());

        // Op 24 initiates v0 -> v1 upgrade: media_ready stays true, but DAVE is not settled.
        dave.reinitialize().unwrap();
        assert!(dave.media_ready());
        assert!(!dave.settled());
        let armed = Instant::now() + RENEGOTIATION;
        deadline = Some(armed);

        // Ignored Op 29 commit with no Welcome after it.
        assert_eq!(dave.group_changed(29, &[0, 5, 1, 2, 3]), Ok(None));

        // Stream ticks must NOT clear deadline while upgrade is unsettled.
        update_stream_negotiation_state(&dave, true, false, &mut deadline);
        assert_eq!(deadline, Some(armed));
    }

    #[test]
    fn unexecuted_transition_keeps_stream_deadline_armed_until_executed() {
        let (_alice, mut dave) = Dave::test_established_pair(9);
        let mut deadline = Some(Instant::now() + RENEGOTIATION);

        update_stream_negotiation_state(&dave, true, false, &mut deadline);
        assert!(deadline.is_none());

        dave.prepare_protocol(5);
        assert!(dave.transitioning() && !dave.settled());
        let armed = Instant::now() + RENEGOTIATION;
        deadline = Some(armed);
        update_stream_negotiation_state(&dave, true, false, &mut deadline);
        assert_eq!(deadline, Some(armed));

        dave.prepare_protocol(6);
        assert_eq!(dave.execute(6), Ok(true));
        assert!(!dave.transitioning() && dave.settled());
        update_stream_negotiation_state(&dave, true, false, &mut deadline);
        assert!(deadline.is_none());
    }

    #[test]
    fn healthy_stream_never_hits_dave_deadline_after_reinit_quick_peer_or_zero_transition() {
        // 1. Op 24 epoch 1 while alone past PEER_GRACE.
        {
            let mut dave = Dave::new(1, 9).unwrap();
            dave.session
                .set_external_sender(&Dave::test_external_sender())
                .unwrap();
            let secured_at = Instant::now();
            let mut now = secured_at + PEER_GRACE + Duration::from_millis(20);
            assert!(dave.should_wait_for_peer());
            dave.enter_sole_member_waiting().unwrap();
            let mut deadline = Some(now + NEGOTIATION);
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            assert!(deadline.is_none());

            dave.reinitialize().unwrap();
            deadline = Some(now + RENEGOTIATION);

            now += Duration::from_millis(20);
            assert!(now >= secured_at + PEER_GRACE && dave.should_wait_for_peer());
            dave.enter_sole_member_waiting().unwrap();
            update_stream_negotiation_state(&dave, true, false, &mut deadline);

            now += Duration::from_secs(35);
            assert!(
                !deadline.is_some_and(|d| now >= d),
                "stream Op 24 epoch 1 while alone must not leave DAVE deadline armed"
            );
        }

        // 2. Viewer joins (Op 11) and leaves (Op 13) inside one tick while alone.
        {
            let mut dave = Dave::new(1, 9).unwrap();
            dave.session
                .set_external_sender(&Dave::test_external_sender())
                .unwrap();
            let secured_at = Instant::now();
            let mut now = secured_at + PEER_GRACE + Duration::from_millis(20);
            dave.enter_sole_member_waiting().unwrap();
            let mut deadline = Some(now + NEGOTIATION);
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            assert!(deadline.is_none());

            assert!(dave.connect(&[2]).unwrap());
            deadline = Some(now + NEGOTIATION);
            assert!(dave.disconnect(2).unwrap());

            now += Duration::from_millis(20);
            assert!(now >= secured_at + PEER_GRACE && dave.should_wait_for_peer());
            dave.enter_sole_member_waiting().unwrap();
            update_stream_negotiation_state(&dave, true, false, &mut deadline);

            now += Duration::from_secs(35);
            assert!(
                !deadline.is_some_and(|d| now >= d),
                "stream join and leave within one tick while alone must not leave DAVE deadline armed"
            );
        }

        // 3. Op 21 with non-zero id followed by Op 21 id 0 inside one tick on an established stream.
        {
            let (mut dave, _peer) = Dave::test_established_pair(9);
            let mut now = Instant::now();
            let mut deadline = Some(now + NEGOTIATION);
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            assert!(deadline.is_none());

            dave.prepare_protocol(5);
            deadline.get_or_insert_with(|| now + RENEGOTIATION);
            dave.prepare_protocol(0);
            assert!(dave.session.is_ready());
            assert_eq!(dave.execute(0), Ok(true));
            assert!(dave.settled());

            now += Duration::from_millis(20);
            update_stream_negotiation_state(&dave, true, false, &mut deadline);

            now += Duration::from_secs(35);
            assert!(
                !deadline.is_some_and(|d| now >= d),
                "stream Op 21 id 5 followed by Op 21 id 0 must not leave DAVE deadline armed"
            );
        }
    }

    #[test]
    fn stream_recoveries_still_hit_deadline_after_30s() {
        // Recovery 1: ignored commit with no Welcome after it.
        {
            let mut dave = Dave::new(2, 9).unwrap();
            dave.start_unencrypted();
            let mut now = Instant::now();
            let mut deadline = Some(now + RENEGOTIATION);
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            dave.reinitialize().unwrap();
            deadline = Some(now + RENEGOTIATION);
            assert_eq!(dave.group_changed(29, &[0, 5, 1, 2, 3]), Ok(None));

            now += Duration::from_millis(20);
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            now += Duration::from_secs(35);
            assert!(
                deadline.is_some_and(|d| now >= d),
                "stream ignored commit with no Welcome must still expire the recovery deadline"
            );
        }

        // Recovery 2: prepared transition that never executes.
        {
            let (mut dave, _peer) = Dave::test_established_pair(9);
            let mut now = Instant::now();
            let mut deadline = Some(now + RENEGOTIATION);
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            dave.prepare_protocol(5);
            deadline = Some(now + RENEGOTIATION);

            now += Duration::from_millis(20);
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            now += Duration::from_secs(35);
            assert!(
                deadline.is_some_and(|d| now >= d),
                "stream prepared transition that never executes must still expire the recovery deadline"
            );
        }
    }

    #[test]
    fn stream_resume_deadline_stays_armed_until_resumed() {
        // Case 1: settled stream loses its control socket and begins Resume.
        {
            let (dave, _peer) = Dave::test_established_pair(9);
            assert!(dave.settled());
            let mut now = Instant::now();
            let resume_deadline = now + RENEGOTIATION;
            let mut deadline = Some(resume_deadline);

            now += Duration::from_millis(20);
            update_stream_negotiation_state(&dave, true, true, &mut deadline);
            assert_eq!(
                deadline,
                Some(resume_deadline),
                "ticks while Resume is in flight must not wipe the stream Resume deadline"
            );
            now += Duration::from_secs(35);
            assert!(deadline.is_some_and(|d| now >= d));

            // Once Op 9 Resumed answers, resuming becomes false and the deadline clears.
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            assert!(deadline.is_none());
        }

        // Case 2: lone waiting stream loses its control socket and begins Resume.
        {
            let mut dave = Dave::new(1, 9).unwrap();
            dave.session
                .set_external_sender(&Dave::test_external_sender())
                .unwrap();
            dave.enter_sole_member_waiting().unwrap();
            assert!(dave.waiting);
            let mut now = Instant::now();
            let resume_deadline = now + RENEGOTIATION;
            let mut deadline = Some(resume_deadline);

            now += Duration::from_millis(20);
            update_stream_negotiation_state(&dave, true, true, &mut deadline);
            assert_eq!(
                deadline,
                Some(resume_deadline),
                "ticks while Resume is in flight on a lone stream must not wipe the Resume deadline"
            );
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            assert!(deadline.is_none());
        }
    }

    fn test_stream_h264_keyframe(bytes: usize) -> EncodedFrame {
        let mut data = vec![0u8, 0, 0, 1, 0x65];
        data.resize(bytes.max(16), 0x5a);
        EncodedFrame {
            data,
            keyframe: true,
            timestamp: 90_000,
            codec: dc_media::VideoCodec::H264,
        }
    }

    fn test_stream_h264_delta(timestamp: u32) -> EncodedFrame {
        EncodedFrame {
            data: vec![0, 0, 0, 1, 0x41, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x11, 0x22, 0x33, 0x44, 0x55],
            keyframe: false,
            timestamp,
            codec: dc_media::VideoCodec::H264,
        }
    }

    #[test]
    fn stream_stage_upgrade_sequences_a_to_d_require_encryption() {
        let now = Instant::now();

        // Sequence A: Op 21 (v1, id=5) -> Op 22 (5) before MLS group is ready.
        {
            let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
            dave.start_unencrypted();
            let mut stage_switch = StreamStageSwitch::default();
            stage_switch.note_unencrypted(&dave);
            let mut deadline = None;
            let mut sender = None;
            let (_ftx, mut frames) = mpsc::channel(4);
            let mut awaiting_keyframe = false;
            let mut sent_keyframe = true;
            let mut live_announced = true;
            let mut pending_audio = VecDeque::new();
            let (_atx, mut sound) = mpsc::channel(4);
            let mut was_watch_active = false;
            let mut mixer = Mixer::stereo();
            let hub = VideoHub::new();
            let mut audio_clock = clock::FrameClock::default();
            let mut receivers = Receivers::default();
            let mut decoders = Decoders::new(hub.clone(), VideoSource::Stream);
            let mut media = StreamSwitchMedia {
                sender: &mut sender,
                frames: &mut frames,
                awaiting_keyframe: &mut awaiting_keyframe,
                sent_keyframe: &mut sent_keyframe,
                live_announced: &mut live_announced,
                pending_audio: &mut pending_audio,
                sound: &mut sound,
                playout: None,
                was_watch_active: &mut was_watch_active,
                stream_gen: 1,
                owner: 1,
                mixer: &mut mixer,
                hub: &hub,
                audio_clock: &mut audio_clock,
                receivers: &mut receivers,
                decoders: &mut decoders,
            };

            let prep = apply_stream_prepare_transition(
                &mut stage_switch,
                &mut dave,
                5,
                StreamTransitionState {
                    resuming: false,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert!(prep.send_ready);
            assert!(!prep.force_keyframe);
            assert!(deadline.is_some());

            let exec = apply_stream_execute_transition(
                &mut stage_switch,
                &mut dave,
                5,
                StreamTransitionState {
                    resuming: false,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert!(!exec.force_keyframe, "switch while MLS unready must not force a premature keyframe");
            assert_eq!(dave.protocol(), 1, "stream Sequence A must set protocol to 1");
            assert!(!dave.media_ready() && !dave.media_secure());
            assert!(
                deadline.is_some(),
                "stream Sequence A must keep recovery deadline armed"
            );
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            assert!(deadline.is_some());
        }

        // Sequence B: Op 21 (v1, id=0) while alone in a Stage v0 stream.
        {
            let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
            dave.start_unencrypted();
            dave.session
                .set_external_sender(&Dave::test_external_sender())
                .unwrap();
            let mut stage_switch = StreamStageSwitch::default();
            stage_switch.note_unencrypted(&dave);
            let mut deadline = Some(now + RENEGOTIATION);
            let mut sender = None;
            let (_ftx, mut frames) = mpsc::channel(4);
            let mut awaiting_keyframe = false;
            let mut sent_keyframe = true;
            let mut live_announced = true;
            let mut pending_audio = VecDeque::new();
            let (_atx, mut sound) = mpsc::channel(4);
            let mut was_watch_active = false;
            let mut mixer = Mixer::stereo();
            let hub = VideoHub::new();
            let mut audio_clock = clock::FrameClock::default();
            let mut receivers = Receivers::default();
            let mut decoders = Decoders::new(hub.clone(), VideoSource::Stream);
            let mut media = StreamSwitchMedia {
                sender: &mut sender,
                frames: &mut frames,
                awaiting_keyframe: &mut awaiting_keyframe,
                sent_keyframe: &mut sent_keyframe,
                live_announced: &mut live_announced,
                pending_audio: &mut pending_audio,
                sound: &mut sound,
                playout: None,
                was_watch_active: &mut was_watch_active,
                stream_gen: 1,
                owner: 1,
                mixer: &mut mixer,
                hub: &hub,
                audio_clock: &mut audio_clock,
                receivers: &mut receivers,
                decoders: &mut decoders,
            };

            apply_stream_prepare_transition(
                &mut stage_switch,
                &mut dave,
                0,
                StreamTransitionState {
                    resuming: false,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert_eq!(dave.protocol(), 1, "stream Sequence B must set protocol to 1");
            assert!(!dave.unencrypted());
            assert!(!dave.media_ready() && !dave.media_secure());
            assert!(dave.waiting);
            assert!(deadline.is_none());
        }

        // Sequence C: Op 21 (v1, id=0) while not alone before MLS group is ready.
        {
            let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
            dave.start_unencrypted();
            assert!(dave.connect(&[2]).unwrap());
            dave.ready = true;
            let mut stage_switch = StreamStageSwitch::default();
            stage_switch.note_unencrypted(&dave);
            let mut deadline = None;
            let mut sender = None;
            let (_ftx, mut frames) = mpsc::channel(4);
            let mut awaiting_keyframe = false;
            let mut sent_keyframe = true;
            let mut live_announced = true;
            let mut pending_audio = VecDeque::new();
            let (_atx, mut sound) = mpsc::channel(4);
            let mut was_watch_active = false;
            let mut mixer = Mixer::stereo();
            let hub = VideoHub::new();
            let mut audio_clock = clock::FrameClock::default();
            let mut receivers = Receivers::default();
            let mut decoders = Decoders::new(hub.clone(), VideoSource::Stream);
            let mut media = StreamSwitchMedia {
                sender: &mut sender,
                frames: &mut frames,
                awaiting_keyframe: &mut awaiting_keyframe,
                sent_keyframe: &mut sent_keyframe,
                live_announced: &mut live_announced,
                pending_audio: &mut pending_audio,
                sound: &mut sound,
                playout: None,
                was_watch_active: &mut was_watch_active,
                stream_gen: 1,
                owner: 1,
                mixer: &mut mixer,
                hub: &hub,
                audio_clock: &mut audio_clock,
                receivers: &mut receivers,
                decoders: &mut decoders,
            };

            apply_stream_prepare_transition(
                &mut stage_switch,
                &mut dave,
                0,
                StreamTransitionState {
                    resuming: false,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert_eq!(dave.protocol(), 1, "stream Sequence C must set protocol to 1");
            assert!(!dave.unencrypted());
            assert!(!dave.media_ready() && !dave.media_secure());
            assert!(deadline.is_some());
            update_stream_negotiation_state(&dave, true, false, &mut deadline);
            assert!(deadline.is_some());
        }

        // Sequence D: Op 21 (v1, id=5), then MLS Welcome (id=6), then Op 22 (5).
        {
            let (mut dave, _peer) = Dave::test_established_pair_for_stage_sequence_d(9);
            let mut stage_switch = StreamStageSwitch::default();
            stage_switch.note_unencrypted(&dave);
            let mut deadline = Some(now + RENEGOTIATION);
            let mut sender = None;
            let (_ftx, mut frames) = mpsc::channel(4);
            let mut awaiting_keyframe = false;
            let mut sent_keyframe = true;
            let mut live_announced = true;
            let mut pending_audio = VecDeque::new();
            let (_atx, mut sound) = mpsc::channel(4);
            let mut was_watch_active = false;
            let mut mixer = Mixer::stereo();
            let hub = VideoHub::new();
            let mut audio_clock = clock::FrameClock::default();
            let mut receivers = Receivers::default();
            let mut decoders = Decoders::new(hub.clone(), VideoSource::Stream);
            let mut media = StreamSwitchMedia {
                sender: &mut sender,
                frames: &mut frames,
                awaiting_keyframe: &mut awaiting_keyframe,
                sent_keyframe: &mut sent_keyframe,
                live_announced: &mut live_announced,
                pending_audio: &mut pending_audio,
                sound: &mut sound,
                playout: None,
                was_watch_active: &mut was_watch_active,
                stream_gen: 1,
                owner: 1,
                mixer: &mut mixer,
                hub: &hub,
                audio_clock: &mut audio_clock,
                receivers: &mut receivers,
                decoders: &mut decoders,
            };

            apply_stream_execute_transition(
                &mut stage_switch,
                &mut dave,
                5,
                StreamTransitionState {
                    resuming: false,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert_eq!(dave.protocol(), 1, "stream Sequence D must set protocol to 1");
            assert!(!dave.unencrypted());
            assert!(dave.transitioning() && !dave.media_secure());
            assert!(deadline.is_some());
        }
    }

    #[test]
    fn stream_stage_upgrade_clears_waiting_video_rtx_history_inbound_video_and_audio_once() {
        let now = Instant::now();
        let is_pli = |(header, _): &([u8; 8], Vec<u8>)| header[1] == 206 && header[0] & 31 == 1;
        let (mut dave, _peer) = Dave::test_stage_upgrade_prepared_pair(9, 7);
        let mut stage_switch = StreamStageSwitch::default();
        stage_switch.note_unencrypted(&dave);
        let mut v0 = Dave::new(2, 9).unwrap().with_stage(true);
        v0.start_unencrypted();
        let mut video = VideoSender::new(200, 201, 150_000, 500_000, 2_500_000);
        let keyframe = test_stream_h264_keyframe(12_000);
        assert_eq!(video.offer(&keyframe, &mut v0, now), Ok(true));

        let mut transport = Transport::new(Mode::Aes256GcmRtpSize, &[9u8; 32]);
        let mut sent_before = Vec::new();
        video
            .flush(now, &mut transport, |pkt| {
                sent_before.push(pkt.to_vec());
                Ok(())
            })
            .unwrap();
        assert!(!sent_before.is_empty(), "need packets in RTX history");
        let first_seq = u16::from_be_bytes([sent_before[0][2], sent_before[0][3]]);

        let mut frame2 = test_stream_h264_keyframe(12_000);
        frame2.timestamp = 93_000;
        assert_eq!(video.offer(&frame2, &mut v0, now), Ok(true));
        assert!(!video.idle(), "need waiting unencrypted packets in pacer");

        let mut sender = Some(video);
        let (ftx, mut frames) = mpsc::channel(4);
        ftx.try_send(CapturedFrame {
            epoch: 0,
            frame: test_stream_h264_keyframe(64),
        })
        .unwrap();
        let mut awaiting_keyframe = false;
        let mut sent_keyframe = true;
        let mut live_announced = true;
        let mut pending_audio = VecDeque::from(vec![0.25f32; 1920]);
        let (atx, mut sound) = mpsc::channel(4);
        atx.try_send(AudioChunk {
            samples: vec![0.1f32; 1920],
        })
        .unwrap();
        let mut was_watch_active = false;
        let mut mixer = Mixer::stereo();
        let hub = VideoHub::new();
        hub.set_sink(Some(Arc::new(|_| {})));
        let mut audio_clock = clock::FrameClock::default();
        // Inbound watched stream video: buffered unencrypted RTP + active decoder slot.
        let mut receivers = Receivers::default();
        receivers.announce(1, 400, 401).unwrap();
        receivers.push(
            rtp::Rtp {
                payload_type: rtp::H264_PAYLOAD_TYPE,
                marker: true,
                ssrc: 400,
                sequence: 1,
                timestamp: 3000,
                transport_sequence: None,
                payload: vec![0x65, 0x88, 0x99],
            },
            now,
        );
        let mut decoders = Decoders::new(hub.clone(), VideoSource::Stream);
        let _ = decoders.offer(1, VideoCodec::H264, vec![0, 0, 0, 1, 0x65, 0x88], 3000, now);
        assert_eq!(decoders.active_slots(), 1);

        let mut deadline = Some(now + RENEGOTIATION);
        let mut media = StreamSwitchMedia {
            sender: &mut sender,
            frames: &mut frames,
            awaiting_keyframe: &mut awaiting_keyframe,
            sent_keyframe: &mut sent_keyframe,
            live_announced: &mut live_announced,
            pending_audio: &mut pending_audio,
            sound: &mut sound,
            playout: None,
            was_watch_active: &mut was_watch_active,
            stream_gen: 1,
            owner: 2,
            mixer: &mut mixer,
            hub: &hub,
            audio_clock: &mut audio_clock,
            receivers: &mut receivers,
            decoders: &mut decoders,
        };

        let effect = apply_stream_execute_transition(
            &mut stage_switch,
            &mut dave,
            7,
            StreamTransitionState {
                resuming: false,
                deadline: &mut deadline,
                now,
            },
            &mut media,
        )
        .unwrap();
        assert_eq!(dave.protocol(), 1);
        assert!(effect.force_keyframe, "switch must force a fresh keyframe");
        assert!(effect.send_pli, "switch must request inbound stream keyframe immediately");
        assert!(awaiting_keyframe && !sent_keyframe, "next picture must be a keyframe");
        assert!(frames.try_recv().is_err(), "stale frames must be drained");
        assert!(pending_audio.is_empty(), "queued stream audio must be cleared");
        assert!(sound.try_recv().is_err(), "queued sound chunks must be drained");
        assert_eq!(decoders.active_slots(), 0, "switch must drop inbound stream decoders");
        assert_eq!(receive::hand_over(&mut receivers, &mut decoders, &mut dave, now), 0);
        assert_eq!(
            receivers.tally().dave_failures,
            0,
            "buffered pre-switch unencrypted stream RTP must not arm decrypt_held"
        );
        assert!(
            receivers.feedback(7, now).iter().any(is_pli),
            "inbound stream must emit PLI immediately after switch"
        );

        // Calling finish a second time must be a no-op (happens at most once).
        let mut second_media = StreamSwitchMedia {
            sender: &mut sender,
            frames: &mut frames,
            awaiting_keyframe: &mut awaiting_keyframe,
            sent_keyframe: &mut sent_keyframe,
            live_announced: &mut live_announced,
            pending_audio: &mut pending_audio,
            sound: &mut sound,
            playout: None,
            was_watch_active: &mut was_watch_active,
            stream_gen: 1,
            owner: 2,
            mixer: &mut mixer,
            hub: &hub,
            audio_clock: &mut audio_clock,
            receivers: &mut receivers,
            decoders: &mut decoders,
        };
        assert!(!stage_switch.finish(&dave, &mut second_media));

        let video = sender.as_mut().unwrap();
        assert!(video.idle(), "waiting unencrypted pacer packets must be thrown away");

        let packets_before = video.stats_snapshot().packets_sent;
        let after = now + Duration::from_secs(1);
        let feedback = rtp::Feedback {
            nacks: vec![first_seq],
            ..rtp::Feedback::default()
        };
        assert!(
            video.feedback_resolved(&feedback, &[], after),
            "NACK for cleared history must request a fresh keyframe instead of resending plaintext"
        );
        let mut sent_after = Vec::new();
        video
            .flush(after, &mut transport, |pkt| {
                sent_after.push(pkt.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(
            video.stats_snapshot().packets_sent,
            packets_before,
            "must neither flush queued unencrypted packets nor resend unencrypted RTX after switch"
        );
        for pkt in &sent_after {
            let opened = transport.open(pkt).expect("probe packet must open");
            assert!(
                opened.payload.is_empty(),
                "only empty RTP padding probes may leave before the first encrypted keyframe"
            );
        }
    }

    #[test]
    fn stream_media_secure_allows_unencrypted_stage_and_blocks_unready_encrypted_group() {
        let mut stage_v0 = Dave::new(1, 9).unwrap().with_stage(true);
        stage_v0.start_unencrypted();
        assert!(!stage_v0.session.is_ready());
        assert!(stage_v0.media_ready() && stage_v0.media_secure());

        let mut enc_v1 = Dave::new(1, 9).unwrap().with_stage(true);
        enc_v1
            .session
            .set_external_sender(&Dave::test_external_sender())
            .unwrap();
        assert!(!enc_v1.media_secure());
        enc_v1.enter_sole_member_waiting().unwrap();
        assert!(!enc_v1.media_secure());

        let (mut settled, _peer) = Dave::test_established_pair(9);
        assert!(settled.media_secure());
        settled.prepare_protocol(5);
        assert!(!settled.media_secure());
        assert_eq!(settled.execute(5), Ok(true));
        assert!(settled.media_secure());
    }

    #[test]
    fn stream_stage_switch_drops_pre_switch_audio_still_waiting_in_playout_ingress() {
        // Unencrypted stream packets already queued in playout.ingress.packets before the
        // RT callback drains them must not play out after the v0 -> v1 switch executes.
        let now = Instant::now();
        let playout = CallPlayout::new(Arc::new(std::sync::atomic::AtomicU32::new(0)));
        let (mut reader, _) = playout.open_reader();
        let stream_gen = playout.begin_stream_session(2);
        assert!(playout.announce_stream_for(stream_gen, 2, 2002, 1.0));

        let mut enc = opus2::Encoder::new(
            48_000,
            opus2::Channels::Stereo,
            opus2::Application::Audio,
        )
        .unwrap();
        let mut opus_out = vec![0u8; 4000];
        let mut tone = [0.0f32; 960 * 2];
        for i in 0..960 {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5;
            tone[i * 2] = s;
            tone[i * 2 + 1] = s;
        }
        for i in 0..6 {
            let len = enc.encode_float(&tone, &mut opus_out).unwrap();
            assert!(playout.push_stream_packet_for(
                stream_gen,
                2,
                2002,
                i as u16,
                i as u32 * 960,
                &opus_out[..len],
            ));
        }

        let (mut dave, _peer) = Dave::test_stage_upgrade_prepared_pair(9, 7);
        let mut stage_switch = StreamStageSwitch::default();
        stage_switch.note_unencrypted(&dave);
        let mut sender = None;
        let (_ftx, mut frames) = mpsc::channel(4);
        let mut awaiting_keyframe = false;
        let mut sent_keyframe = true;
        let mut live_announced = true;
        let mut pending_audio = VecDeque::new();
        let (_atx, mut sound) = mpsc::channel(4);
        let mut was_watch_active = true;
        let mut mixer = Mixer::stereo();
        let hub = VideoHub::new();
        let mut audio_clock = clock::FrameClock::default();
        let mut receivers = Receivers::default();
        let mut decoders = Decoders::new(hub.clone(), VideoSource::Stream);
        let mut deadline = Some(now + RENEGOTIATION);
        let mut media = StreamSwitchMedia {
            sender: &mut sender,
            frames: &mut frames,
            awaiting_keyframe: &mut awaiting_keyframe,
            sent_keyframe: &mut sent_keyframe,
            live_announced: &mut live_announced,
            pending_audio: &mut pending_audio,
            sound: &mut sound,
            playout: Some(&playout),
            was_watch_active: &mut was_watch_active,
            stream_gen,
            owner: 2,
            mixer: &mut mixer,
            hub: &hub,
            audio_clock: &mut audio_clock,
            receivers: &mut receivers,
            decoders: &mut decoders,
        };
        apply_stream_execute_transition(
            &mut stage_switch,
            &mut dave,
            7,
            StreamTransitionState {
                resuming: false,
                deadline: &mut deadline,
                now,
            },
            &mut media,
        )
        .unwrap();

        let mut half = [0.0f32; 960];
        let mut max_rms = 0.0f32;
        for _ in 0..12 {
            if reader.pull_10ms(&mut half, true) {
                let rms = (half.iter().map(|s| s * s).sum::<f32>() / half.len() as f32).sqrt();
                max_rms = max_rms.max(rms);
            }
        }
        assert!(
            max_rms < 1e-4,
            "pre-switch unencrypted stream audio queued in playout ingress must not play after v1 switch (rms={max_rms})"
        );
    }

    #[test]
    fn normal_v1_stream_joins_and_leaves_match_d75e1891_keyframes_and_dropped_pictures() {
        // An ordinary v1 stream over 3 joins and 2 leaves must match baseline behavior:
        // - 0 clears/keyframes on Op 21 / Op 22
        // - on Op 29 (5 commits): 1 Force::DaveEpoch per commit, sender cleared, frames/sound/
        //   pending_audio NOT drained, awaiting_keyframe/sent_keyframe/live_announced preserved,
        //   so delta frames after Op 22 are accepted with 0 dropped pictures and 0 Force::Awaiting.
        let server = crate::dave::tests::TestDelivery::new();
        let mut alice = Dave::new(1, 9).unwrap();
        let mut bob = Dave::new(2, 9).unwrap();
        alice.session.set_external_sender(&server.external).unwrap();
        bob.session.set_external_sender(&server.external).unwrap();
        alice.connect(&[1, 2]).unwrap();
        bob.connect(&[1, 2]).unwrap();
        let bob_pkg = bob.key_package().unwrap();
        let (commit1, welcome1) = server.add(&mut alice, &bob_pkg);
        let id1 = 1u16.to_be_bytes();
        assert_eq!(bob.group_changed(30, &[&id1[..], &welcome1].concat()), Ok(Some(1)));
        assert_eq!(alice.group_changed(29, &[&id1[..], &commit1].concat()), Ok(Some(1)));
        alice.execute(1).unwrap();
        bob.execute(1).unwrap();

        let now = Instant::now();
        let mut stage_switch = StreamStageSwitch::default();
        let mut video = VideoSender::new(200, 201, 150_000, 500_000, 2_500_000);
        assert_eq!(video.offer(&test_stream_h264_keyframe(12_000), &mut alice, now), Ok(true));
        let mut sender = Some(video);
        let (ftx, mut frames) = mpsc::channel(4);
        ftx.try_send(CapturedFrame {
            epoch: 0,
            frame: test_stream_h264_delta(93_000),
        })
        .unwrap();
        let mut awaiting_keyframe = false;
        let mut sent_keyframe = true;
        let mut live_announced = true;
        let mut pending_audio = VecDeque::from(vec![0.25f32; 1920]);
        let (atx, mut sound) = mpsc::channel(4);
        atx.try_send(AudioChunk {
            samples: vec![0.1f32; 1920],
        })
        .unwrap();
        let mut was_watch_active = false;
        let mut mixer = Mixer::stereo();
        let hub = VideoHub::new();
        let mut audio_clock = clock::FrameClock::default();
        let mut receivers = Receivers::default();
        let mut decoders = Decoders::new(hub.clone(), VideoSource::Stream);
        let mut deadline = None;

        let mut forced_new_viewer = 0usize;
        let mut forced_dave_epoch = 0usize;
        let mut forced_awaiting = 0usize;
        let mut dropped_pictures = 0usize;
        let mut ts = 96_000u32;

        let steps: [(bool, u64, u16); 5] = [
            (true, 3, 2),
            (true, 4, 3),
            (false, 3, 4),
            (true, 5, 5),
            (false, 4, 6),
        ];
        for (is_join, user, tid) in steps {
            let was_ready = alice.ready;
            let commit = if is_join {
                assert!(alice.connect(&[user]).unwrap());
                if was_ready {
                    alice.ready = true;
                }
                forced_new_viewer += 1;
                let mut joiner = Dave::new(user, 9).unwrap();
                joiner.session.set_external_sender(&server.external).unwrap();
                let pkg = joiner.key_package().unwrap();
                server.add(&mut alice, &pkg).0
            } else {
                assert!(alice.disconnect(user).unwrap());
                if was_ready {
                    alice.ready = true;
                }
                server.remove(&mut alice, user)
            };
            let id_bytes = tid.to_be_bytes();
            assert_eq!(
                alice.group_changed(29, &[&id_bytes[..], &commit].concat()),
                Ok(Some(tid))
            );
            {
                let mut media = StreamSwitchMedia {
                    sender: &mut sender,
                    frames: &mut frames,
                    awaiting_keyframe: &mut awaiting_keyframe,
                    sent_keyframe: &mut sent_keyframe,
                    live_announced: &mut live_announced,
                    pending_audio: &mut pending_audio,
                    sound: &mut sound,
                    playout: None,
                    was_watch_active: &mut was_watch_active,
                    stream_gen: 1,
                    owner: 2,
                    mixer: &mut mixer,
                    hub: &hub,
                    audio_clock: &mut audio_clock,
                    receivers: &mut receivers,
                    decoders: &mut decoders,
                };
                assert!(!stage_switch.finish(&alice, &mut media));
            }
            // Exact d75e1891 Op 29 path for !dave.unencrypted(): clears sender + forces DaveEpoch,
            // leaving frames/sound/pending_audio and awaiting/sent_keyframe/live_announced intact.
            if let Some(s) = sender.as_mut() {
                s.clear();
            }
            forced_dave_epoch += 1;

            {
                let mut media = StreamSwitchMedia {
                    sender: &mut sender,
                    frames: &mut frames,
                    awaiting_keyframe: &mut awaiting_keyframe,
                    sent_keyframe: &mut sent_keyframe,
                    live_announced: &mut live_announced,
                    pending_audio: &mut pending_audio,
                    sound: &mut sound,
                    playout: None,
                    was_watch_active: &mut was_watch_active,
                    stream_gen: 1,
                    owner: 2,
                    mixer: &mut mixer,
                    hub: &hub,
                    audio_clock: &mut audio_clock,
                    receivers: &mut receivers,
                    decoders: &mut decoders,
                };
                let exec = apply_stream_execute_transition(
                    &mut stage_switch,
                    &mut alice,
                    tid,
                    StreamTransitionState {
                        resuming: false,
                        deadline: &mut deadline,
                        now,
                    },
                    &mut media,
                )
                .unwrap();
                assert!(!exec.force_keyframe);
            }
            // Frame arriving right after Op 22: matches d75e1891 (not dropped, no Force::Awaiting).
            let delta = test_stream_h264_delta(ts);
            ts += 3_000;
            if awaiting_keyframe && !delta.keyframe && !sent_keyframe {
                dropped_pictures += 1;
                forced_awaiting += 1;
            } else {
                assert_eq!(sender.as_mut().unwrap().offer(&delta, &mut alice, now), Ok(true));
            }
        }
        assert_eq!(forced_new_viewer, 3);
        assert_eq!(forced_dave_epoch, 5);
        assert_eq!(forced_awaiting, 0, "normal v1 stream matches d75e1891: 0 Force::Awaiting");
        assert_eq!(dropped_pictures, 0, "normal v1 stream matches d75e1891: 0 dropped pictures");
        assert!(!awaiting_keyframe && sent_keyframe && live_announced);
        assert_eq!(pending_audio.len(), 1920);
        assert!(frames.try_recv().is_ok());
        assert!(sound.try_recv().is_ok());
    }

    #[test]
    fn stream_watch_audio_plays_during_stage_prepare_on_both_playout_paths_and_clears_on_switch() {
        // Between preparing (Op 24 / Op 21 / Op 30) and executing (Op 22) a Stage upgrade,
        // both CallPlayout and headless Mixer keep playing unencrypted audio (matching module 510098
        // and call audio), and clear at the switch.
        let mut now = Instant::now();
        let (mut dave, _peer) = Dave::test_stage_upgrade_prepared_pair(9, 7);
        assert!(dave.media_ready() && !dave.media_secure());

        let mut enc = opus2::Encoder::new(
            48_000,
            opus2::Channels::Stereo,
            opus2::Application::Audio,
        )
        .unwrap();
        let mut opus_out = vec![0u8; 4000];
        let mut tone = [0.0f32; 960 * 2];
        for i in 0..960 {
            let s = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5;
            tone[i * 2] = s;
            tone[i * 2 + 1] = s;
        }
        let mut pkts = Vec::new();
        for _ in 0..6 {
            let len = enc.encode_float(&tone, &mut opus_out).unwrap();
            pkts.push(opus_out[..len].to_vec());
        }

        // Path 1: CallPlayout stays active and plays during prepared upgrade (!media_secure, media_ready).
        let playout = CallPlayout::new(Arc::new(std::sync::atomic::AtomicU32::new(0)));
        let (mut reader, _) = playout.open_reader();
        let stream_gen = playout.begin_stream_session(1);
        assert!(playout.announce_stream_for(stream_gen, 1, 2002, 1.0));
        let mut was_watch_active = true;
        let mut mixer = Mixer::stereo();
        let hub = VideoHub::new();
        let mut audio_clock = clock::FrameClock::default();
        for (i, p) in pkts.iter().enumerate() {
            assert!(playout.push_stream_packet_for(stream_gen, 1, 2002, i as u16, i as u32 * 960, p));
        }
        let mut watch = WatchAudio {
            playout: Some(&playout),
            was_active: &mut was_watch_active,
            stream_gen,
            owner: 1,
            mixer: &mut mixer,
            hub: &hub,
            audio_queue: 1,
            audio_clock: &mut audio_clock,
        };
        tick_watch_audio(&dave, true, &mut watch, now);
        assert!(was_watch_active, "CallPlayout path must stay active during prepared Stage upgrade");
        let mut half = [0.0f32; 960];
        let mut playout_rms = 0.0f32;
        for _ in 0..12 {
            if reader.pull_10ms(&mut half, true) {
                let rms = (half.iter().map(|s| s * s).sum::<f32>() / half.len() as f32).sqrt();
                playout_rms = playout_rms.max(rms);
            }
        }
        assert!(
            playout_rms > 0.05,
            "CallPlayout path must keep playing unencrypted audio during prepare (rms={playout_rms})"
        );

        // Path 2: headless Mixer + VideoHub also keeps playing during prepared Stage upgrade.
        let hub2 = VideoHub::new();
        let (audio_queue, _, _) = hub2.begin_stream_session(1);
        let mut mixer2 = Mixer::stereo();
        mixer2.announce(1, 2002).unwrap();
        for (i, p) in pkts.iter().enumerate() {
            mixer2.push(2002, i as u16, i as u32 * 960, p);
        }
        let mut clock2 = clock::FrameClock::default();
        let mut was_active2 = false;
        for _ in 0..6 {
            let mut watch2 = WatchAudio {
                playout: None,
                was_active: &mut was_active2,
                stream_gen: 1,
                owner: 1,
                mixer: &mut mixer2,
                hub: &hub2,
                audio_queue,
                audio_clock: &mut clock2,
            };
            tick_watch_audio(&dave, true, &mut watch2, now);
            now += Duration::from_millis(20);
        }
        let mut headless_rms = 0.0f32;
        for _ in 0..6 {
            if let Some(frame) = hub2.pop_stream_audio(None) {
                let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
                headless_rms = headless_rms.max(rms);
            }
        }
        assert!(
            headless_rms > 0.05,
            "headless Mixer path must keep playing unencrypted audio during prepare (rms={headless_rms})"
        );

        // At the switch (Op 22), both paths are cleared cleanly.
        let mut stage_switch = StreamStageSwitch::default();
        stage_switch.note_unencrypted(&dave);
        let mut sender = None;
        let (_ftx, mut frames) = mpsc::channel(4);
        let mut awaiting_keyframe = false;
        let mut sent_keyframe = true;
        let mut live_announced = true;
        let mut pending_audio = VecDeque::new();
        let (_atx, mut sound) = mpsc::channel(4);
        let mut receivers = Receivers::default();
        let mut decoders = Decoders::new(hub2.clone(), VideoSource::Stream);
        let mut deadline = Some(now + RENEGOTIATION);
        let mut media = StreamSwitchMedia {
            sender: &mut sender,
            frames: &mut frames,
            awaiting_keyframe: &mut awaiting_keyframe,
            sent_keyframe: &mut sent_keyframe,
            live_announced: &mut live_announced,
            pending_audio: &mut pending_audio,
            sound: &mut sound,
            playout: None,
            was_watch_active: &mut was_active2,
            stream_gen: 1,
            owner: 1,
            mixer: &mut mixer2,
            hub: &hub2,
            audio_clock: &mut clock2,
            receivers: &mut receivers,
            decoders: &mut decoders,
        };
        apply_stream_execute_transition(
            &mut stage_switch,
            &mut dave,
            7,
            StreamTransitionState {
                resuming: false,
                deadline: &mut deadline,
                now,
            },
            &mut media,
        )
        .unwrap();
        assert_eq!(dave.protocol(), 1);
        assert!(
            hub2.pop_stream_audio(None).is_none(),
            "headless VideoHub stream audio must be cleared at v0 -> v1 switch"
        );
    }

    #[test]
    fn lone_stage_v0_stream_upgraded_via_op24_stays_connected_past_30s() {
        // Lone user in a Stage v0 stream receiving Op 24 (epoch 1, v1) switches to v1,
        // enters sole-member waiting on tick, and clears deadline instead of dropping after 30 s.
        let mut now = Instant::now();
        let secured_at = now;
        let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
        dave.start_unencrypted();
        dave.session
            .set_external_sender(&Dave::test_external_sender())
            .unwrap();
        let mut stage_switch = StreamStageSwitch::default();
        stage_switch.note_unencrypted(&dave);
        let mut sender = None;
        let (_ftx, mut frames) = mpsc::channel(4);
        let mut awaiting_keyframe = false;
        let mut sent_keyframe = true;
        let mut live_announced = true;
        let mut pending_audio = VecDeque::new();
        let (_atx, mut sound) = mpsc::channel(4);
        let mut was_watch_active = false;
        let mut mixer = Mixer::stereo();
        let hub = VideoHub::new();
        let mut audio_clock = clock::FrameClock::default();
        let mut receivers = Receivers::default();
        let mut decoders = Decoders::new(hub.clone(), VideoSource::Stream);
        let mut deadline = None;

        let mut media = StreamSwitchMedia {
            sender: &mut sender,
            frames: &mut frames,
            awaiting_keyframe: &mut awaiting_keyframe,
            sent_keyframe: &mut sent_keyframe,
            live_announced: &mut live_announced,
            pending_audio: &mut pending_audio,
            sound: &mut sound,
            playout: None,
            was_watch_active: &mut was_watch_active,
            stream_gen: 1,
            owner: 1,
            mixer: &mut mixer,
            hub: &hub,
            audio_clock: &mut audio_clock,
            receivers: &mut receivers,
            decoders: &mut decoders,
        };
        assert!(apply_stream_prepare_epoch(&mut stage_switch, &mut dave, &mut deadline, now, &mut media).unwrap());
        assert_eq!(dave.protocol(), 1);
        assert!(!dave.media_ready() && !dave.media_secure());

        now = secured_at + PEER_GRACE;
        assert!(dave.should_wait_for_peer());
        dave.enter_sole_member_waiting().unwrap();
        update_stream_negotiation_state(&dave, true, false, &mut deadline);
        assert!(dave.waiting);
        assert!(deadline.is_none());

        now += Duration::from_secs(35);
        assert!(
            !deadline.is_some_and(|d| now >= d),
            "lone Stage v0 stream upgraded via Op 24 must not time out after 30 s"
        );
    }

    #[test]
    fn device_source_limits_and_error_classification_are_local() {
        let settings = dc_media::camera::DeviceStreamSettings::new(
            "mf:ugreen-25773".into(),
            screen::Resolution::P1080,
            60,
        )
        .expect("1080p60 device settings");
        let source = StreamSource::Device(DeviceSource {
            settings,
            audio_device: Some("Digital Audio Interface (UGREEN)".into()),
            sound: true,
        });
        assert_eq!(
            source.limits(),
            Limits {
                bitrate: screen::BITRATE_HIGH,
                framerate: 60,
                width: 1920,
                height: 1080,
                resolution: Some((1920, 1080)),
            }
        );

        let not_found = dc_media::Error::Unavailable(dc_media::camera::NOT_FOUND.into());
        assert_eq!(device_start_error(&not_found), DEVICE_CAPTURE_NOT_FOUND);
        let busy = dc_media::Error::Unavailable(dc_media::camera::BUSY.into());
        assert_eq!(device_start_error(&busy), DEVICE_CAPTURE_BUSY);
        let denied = dc_media::Error::Unavailable(dc_media::camera::DENIED.into());
        assert_eq!(device_start_error(&denied), DEVICE_CAPTURE_DENIED);

        for text in [
            DEVICE_CAPTURE_FAILED,
            DEVICE_CAPTURE_BUSY,
            DEVICE_CAPTURE_DENIED,
            DEVICE_CAPTURE_NOT_FOUND,
            DEVICE_CAPTURE_ENDED,
            DEVICE_CAPTURE_UNPLUGGED,
        ] {
            let reason = DisconnectReason::Failed(text);
            assert!(ended_locally(&reason), "{text} must not trigger reconnect loop");
            assert_eq!(device_stream_error(&reason), Some(text));
        }
        assert_eq!(device_stream_error(&DisconnectReason::Requested), None);
    }

    #[test]
    fn fake_device_stream_delivers_encoded_frames_to_sender_preview_stop_and_unplug() {
        let settings = dc_media::camera::DeviceStreamSettings::new(
            "mf:fake-card".into(),
            screen::Resolution::P480,
            30,
        )
        .unwrap();
        let (frame_tx, mut frame_rx) = mpsc::channel::<EncodedFrame>(FRAME_QUEUE);
        let worker = dc_media::camera::StreamWorker::start_with_source(
            settings.clone(),
            screen::BITRATE_STANDARD,
            |stop, target, opened, emit| {
                let (w, h) = (target.width as u32, target.height as u32);
                opened(w, h);
                let mut shade = 30u8;
                while !stop.load(Ordering::Acquire) {
                    let mut rgba = vec![shade; target.width * target.height * 4];
                    for px in rgba.as_chunks_mut::<4>().0.iter_mut().take(target.width) {
                        px[3] = 255;
                    }
                    emit(dc_media::camera::CapturedFrame {
                        width: w,
                        height: h,
                        rgba,
                    })?;
                    shade = shade.wrapping_add(11);
                    std::thread::sleep(Duration::from_millis(15));
                }
                Ok(())
            },
            move |frame| {
                let _ = frame_tx.try_send(frame);
            },
        )
        .expect("fake device stream started");

        let capture = Capture::Device(DeviceCapture {
            audio: None,
            video: worker,
            soundshare_failed: false,
        });

        let hub = VideoHub::new();
        let local_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let local_seen_cb = local_seen.clone();
        hub.set_sink(Some(Arc::new(move |frame| {
            assert_eq!(frame.user, 42);
            assert_eq!(frame.source, VideoSource::Stream(42));
            local_seen_cb.fetch_add(1, Ordering::Relaxed);
        })));
        assert!(capture.show_locally(hub, 42));

        let mut sender = VideoSender::new(
            2001,
            2002,
            STREAM_MIN_BITRATE,
            screen::BITRATE_STANDARD,
            screen::BITRATE_STANDARD,
        );
        sender.set_screen_share(true);
        sender.set_framerate(settings.fps);

        let mut queued_frames = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while queued_frames < 2 && std::time::Instant::now() < deadline {
            if let Ok(frame) = frame_rx.try_recv() {
                if queued_frames == 0 {
                    assert!(frame.keyframe, "first device frame must be a keyframe");
                }
                let ok = sender
                    .offer_plain(&frame.data, frame.timestamp, frame.keyframe, Instant::now())
                    .expect("sender accepted encoded device frame");
                assert!(ok);
                queued_frames += 1;
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(queued_frames >= 2, "encoded frames reached VideoSender");
        assert!(sender.queue_state(Instant::now()).0 > 0, "RTP packets queued");
        assert!(local_seen.load(Ordering::Relaxed) >= 1, "local stream tile got pictures");
        let thumb = capture.preview().expect("preview thumbnail available");
        assert!(jpeg_thumbnail(&thumb).is_some(), "thumbnail encodes to JPEG");
        assert!(capture.end_reason().is_none());
        assert!(capture.stop_for_replacement(), "stop released device thread");

        // Mid-stream unplug ends cleanly with DEVICE_CAPTURE_UNPLUGGED.
        let (unplug_tx, _unplug_rx) = mpsc::channel::<EncodedFrame>(FRAME_QUEUE);
        let unplug_worker = dc_media::camera::StreamWorker::start_with_source(
            settings,
            screen::BITRATE_STANDARD,
            |_stop, target, opened, emit| {
                let (w, h) = (target.width as u32, target.height as u32);
                opened(w, h);
                emit(dc_media::camera::CapturedFrame {
                    width: w,
                    height: h,
                    rgba: vec![99u8; target.width * target.height * 4],
                })?;
                Err(dc_media::Error::device_disconnected(
                    "The camera was disconnected",
                ))
            },
            move |frame| {
                let _ = unplug_tx.try_send(frame);
            },
        )
        .expect("unplug fake device opened");
        let unplug_capture = Capture::Device(DeviceCapture {
            audio: None,
            video: unplug_worker,
            soundshare_failed: false,
        });
        let wait_end = std::time::Instant::now() + Duration::from_secs(2);
        let mut reason = None;
        while std::time::Instant::now() < wait_end {
            if let Some(found) = unplug_capture.end_reason() {
                reason = Some(found);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(reason, Some(DisconnectReason::Failed(DEVICE_CAPTURE_UNPLUGGED)));
        assert!(ended_locally(reason.as_ref().unwrap()));
        assert!(unplug_capture.stop_for_replacement());
    }

    #[test]
    fn device_capture_reports_audio_worker_death_and_negotiated_limits() {
        // A 720p-only device started at 1080p must announce 1280x720, not 1920x1080.
        let settings = dc_media::camera::DeviceStreamSettings::new(
            "mf:720p-card".into(),
            screen::Resolution::P1080,
            30,
        )
        .unwrap();
        let source = StreamSource::Device(DeviceSource {
            settings: settings.clone(),
            audio_device: None,
            sound: true,
        });
        let worker = dc_media::camera::StreamWorker::start_with_source(
            settings,
            screen::BITRATE_STANDARD,
            |stop, _target, opened, emit| {
                opened(1280, 720);
                while !stop.load(Ordering::Acquire) {
                    emit(dc_media::camera::CapturedFrame {
                        width: 1280,
                        height: 720,
                        rgba: vec![64u8; 1280 * 720 * 4],
                    })?;
                    std::thread::sleep(Duration::from_millis(15));
                }
                Ok(())
            },
            |_| {},
        )
        .expect("fake device started");

        let audio_stop = Arc::new(AtomicBool::new(false));
        let audio_failed = Arc::new(AtomicBool::new(false));
        let audio_finished = Arc::new(AtomicBool::new(false));
        let capture = Capture::Device(DeviceCapture {
            audio: Some(crate::audio::DeviceAudioCapture::from_test_flags(
                audio_stop.clone(),
                audio_failed.clone(),
                audio_finished.clone(),
            )),
            video: worker,
            soundshare_failed: false,
        });

        let limits = capture.effective_limits(&source);
        assert_eq!((limits.width, limits.height), (1280, 720));
        assert_eq!(limits.resolution, Some((1280, 720)));

        // Healthy audio worker -> soundshare_failed is false.
        assert!(!capture.soundshare_failed());
        // Worker dies silently without a stop request -> reported via soundshare_failed.
        audio_finished.store(true, Ordering::Release);
        assert!(capture.soundshare_failed());
        // Reset finished and simulate fatal cpal error callback -> also reported.
        audio_finished.store(false, Ordering::Release);
        assert!(!capture.soundshare_failed());
        audio_failed.store(true, Ordering::Release);
        assert!(capture.soundshare_failed());

        assert!(capture.stop_for_replacement());
    }

    #[test]
    fn device_start_retries_transient_busy_and_stops_immediately_on_other_errors() {
        let mut attempts = 0usize;
        let ok = start_device_with_busy_retry(
            Duration::from_millis(300),
            Duration::from_millis(5),
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(dc_media::Error::Unavailable(dc_media::camera::BUSY.into()))
                } else {
                    Ok(42usize)
                }
            },
        );
        assert_eq!(ok.unwrap(), 42);
        assert_eq!(attempts, 3);

        // Persistent BUSY times out cleanly and maps to DEVICE_CAPTURE_BUSY.
        let mut busy_attempts = 0usize;
        let err = start_device_with_busy_retry(
            Duration::from_millis(30),
            Duration::from_millis(5),
            || -> dc_media::Result<()> {
                busy_attempts += 1;
                Err(dc_media::Error::Unavailable(dc_media::camera::BUSY.into()))
            },
        )
        .unwrap_err();
        assert!(busy_attempts >= 2);
        assert_eq!(device_start_error(&err), DEVICE_CAPTURE_BUSY);

        // Non-BUSY errors (e.g. DENIED) fail immediately without retrying.
        let mut denied_attempts = 0usize;
        let err = start_device_with_busy_retry(
            Duration::from_millis(200),
            Duration::from_millis(5),
            || -> dc_media::Result<()> {
                denied_attempts += 1;
                Err(dc_media::Error::Unavailable(dc_media::camera::DENIED.into()))
            },
        )
        .unwrap_err();
        assert_eq!(denied_attempts, 1);
        assert_eq!(device_start_error(&err), DEVICE_CAPTURE_DENIED);
    }

    #[test]
    fn local_preview_handoff_tracks_no_sink_and_first_delivery_once() {
        let hub = VideoHub::new();
        let trace = LocalHubTrace::default();
        let make_picture = || {
            dc_media::Picture::from_bytes(4, 2, dc_media::Layout::I420, vec![128u8; 4 * 2 * 3 / 2])
        };

        // Without a registered video sink, handoff drops cleanly and latches `no_sink` once.
        assert!(!deliver_local_preview(&hub, 77, make_picture(), false, &trace));
        assert!(!trace.record_no_sink());
        assert!(!deliver_local_preview(&hub, 77, make_picture(), false, &trace));

        // Once a UI sink attaches, frames deliver to the own stream tile and latch `delivered` once.
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink_seen = seen.clone();
        hub.set_sink(Some(Arc::new(move |frame| {
            sink_seen.lock().unwrap().push((
                frame.user,
                frame.source,
                frame.picture.width,
                frame.picture.height,
                frame.colour.bt709,
            ));
        })));
        assert!(deliver_local_preview(&hub, 77, make_picture(), true, &trace));
        assert!(!trace.record_delivered());
        assert!(deliver_local_preview(&hub, 77, make_picture(), false, &trace));

        let frames = seen.lock().unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], (77, VideoSource::Stream(77), 4, 2, true));
        assert_eq!(frames[1], (77, VideoSource::Stream(77), 4, 2, false));
    }

    #[test]
    fn stream_source_kind_label_identifies_capture_variant() {
        let screen = StreamSource::Screen(screen::Settings {
            source: screen::SourceId::Display(1),
            width: 1280,
            height: 720,
            fps: 30,
            bitrate: screen::BITRATE_STANDARD,
            cursor: true,
            audio: false,
            max_resolution: Some((1280, 720)),
            codec: dc_media::VideoCodec::H264,
            overrides: screen::Overrides::default(),
        });
        assert_eq!(screen.kind_label(), "screen");

        let device = StreamSource::Device(DeviceSource {
            settings: dc_media::camera::DeviceStreamSettings {
                device_id: "cam0".into(),
                width: 1280,
                height: 720,
                fps: 30,
                bitrate: screen::BITRATE_STANDARD,
                max_resolution: Some((1280, 720)),
                codec: dc_media::VideoCodec::H264,
                overrides: screen::Overrides::default(),
            },
            audio_device: None,
            sound: false,
        });
        assert_eq!(device.kind_label(), "device");

        let synthetic = StreamSource::Synthetic {
            width: 640,
            height: 360,
            fps: 15,
            bitrate: screen::BITRATE_MIN,
        };
        assert_eq!(synthetic.kind_label(), "synthetic");
    }
}
