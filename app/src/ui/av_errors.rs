//! The AV warnings over a stream's and a camera's tile: the error manager of module 822209 over the accumulated
//! statistics of `MediaEngineStatsStore` (module 624694), and the warning icon of module 93067.
//!
//! - Statistics: each sample of a connection's video (packets sent or received, packets lost, the encode or decode
//!   frame rate) is kept, up to 31; the short window is the last 15 samples against the one before them (`E(i, 15)`),
//!   the long window the last 30 against the one that left (`s[i].shift()`). A window's frame rate is the mean of its
//!   samples', its loss the lost packets over sent-or-received plus lost. A rule reads a window only once both have 15
//!   samples (`F`).
//! - Rules (`q`): watching a stream (not our own, not paused), `stream-view-low-fps` when either window's frame rate is
//!   under `B` of the stream's maximum frame rate (3, 8, 15 or 30) once incoming video has been on for 10 seconds,
//!   `stream-view-high-packet-loss` over 10% loss; our own stream with viewers, `stream-send-low-encode-fps` under `B`
//!   of what we send (skipped while paused), `stream-send-high-packet-loss` over 10% outbound loss,
//!   `stream-soundshare-failed` when system audio capture failed to attach, and `stream-send-network-quality` when a
//!   connected stream reports ping > 500 ms or outbound loss > 10% (`921747`); our camera, `camera-send-low-encode-fps`
//!   under 10 frames a second. A stream's warning is the first of `r` in module 821715 (sound share, packet loss,
//!   frame rate, network).
//! - The icon (module 93067, `root_0_PsGx`): the 20px CircleErrorIcon in `--yellow-300`; over it (or focused) a 200px
//!   popout under it (`popout_0_PsGx`: `--background-surface-high`, 8px 12px, the inset 1px `--border-subtle` and
//!   the high shadow) with the message (275731 for a stream, 289552 for our camera) and "Error: {code}" (plus
//!   ` ({avError})` in Developer Mode) linking the AV error codes article, 8px under it; it closes 250 ms after the
//!   pointer leaves both.

use super::{Root, color, icon};
use gpui::{AnyElement, Context, FontWeight, IntoElement, SharedString, div, prelude::*, px};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// `w`/`x`: incoming video must have been on this long.
const INCOMING_SETTLE: Duration = Duration::from_secs(10);
/// `$`/`V` of module 822209: outbound low-FPS warnings stay quiet for 20 seconds after remote wants become non-zero.
const REMOTE_WANTS_SETTLE: Duration = Duration::from_secs(20);
/// Module 822209 (`CAMERA_SEND_LOW_FPS`): camera low-FPS ceiling below 10 frames a second.
const CAMERA_LOW_FPS_FLOOR: f32 = 10.;
/// Minimum share of source-delivered pictures that must be encoded before a slow/still source can count as behind.
const DELIVERED_KEEP_RATIO: f32 = 0.75;
/// For synchronous capture-encode pipelines (camera), an encoder using at least this share of wall time while under
/// the floor is itself throttling capture rather than waiting on a dark sensor.
const ENCODER_SATURATED_RATIO: f32 = 0.75;
/// Minimum interval between producer snapshots before a new outbound FPS sample is appended (never sample the same
/// second twice).
const MIN_SAMPLE_STEP: Duration = Duration::from_millis(500);
/// `F`'s default `n`.
const MIN_POINTS: usize = 15;
/// `AV_ERROR_CODES` ("30952914470807", module 652215) through `getArticleURL`.
const CODES_ARTICLE: &str = "https://support.discord.com/hc/en-us/articles/30952914470807";

#[cfg(target_os = "macos")]
pub(super) const SCREEN_AUDIO_UNAVAILABLE: &str =
    "Your screen is sharing without system audio. Check Screen & System Audio Recording in System Settings, then restart the share.";

/// One sample of a connection's video.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Sample {
    pub packets: u64,
    pub lost: u64,
    pub fps: f32,
}

/// A window's accumulated statistics (`c` of module 624694).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Accumulated {
    pub frame_rate: f32,
    pub loss_rate: f32,
    pub points: usize,
}

/// The last `n` samples against the one before them.
pub(super) fn window(history: &VecDeque<Sample>, n: usize) -> Option<Accumulated> {
    let newest = history.back()?;
    let (old, points): (Option<&Sample>, Vec<&Sample>) = if history.len() > n {
        (
            history.get(history.len() - 1 - n),
            history.iter().skip(history.len() - n).collect(),
        )
    } else {
        (None, history.iter().collect())
    };
    let (packets, lost) = match old {
        Some(old) => (
            newest.packets.saturating_sub(old.packets),
            newest.lost.saturating_sub(old.lost),
        ),
        None => (newest.packets, newest.lost),
    };
    let frame_rate = points.iter().map(|s| s.fps).sum::<f32>() / points.len() as f32;
    let total = packets + lost;
    Some(Accumulated {
        frame_rate,
        loss_rate: if total == 0 {
            0.
        } else {
            lost as f32 / total as f32
        },
        points: points.len(),
    })
}

/// `F`: both windows, once each has 15 samples.
pub(super) fn windows(history: &VecDeque<Sample>) -> Option<(Accumulated, Accumulated)> {
    let short = window(history, 15)?;
    let long = window(history, 30)?;
    (short.points >= MIN_POINTS && long.points >= MIN_POINTS).then_some((short, long))
}

/// `B`: the frame rate under which a stream of `max` frames a second counts as low.
pub(super) fn low_fps_floor(max: u32) -> f32 {
    match max {
        0..=5 => 3.,
        6..=15 => 8.,
        16..=30 => 15.,
        _ => 30.,
    }
}

/// One monotonic counter snapshot of an outbound video sender (stream or camera) at `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OutboundCounter {
    pub delivered: u64,
    pub encoded: u64,
    pub encode_busy_us: u64,
    pub at: Instant,
}

/// One per-second rate sample computed from two consecutive [`OutboundCounter`] snapshots.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct OutboundFpsSample {
    pub delivered_fps: f32,
    pub encoded_fps: f32,
    pub encode_busy_ratio: f32,
}

/// Accumulated outbound delivery and encode rates over a short (15) or long (30) window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct OutboundFpsWindow {
    pub delivered_fps: f32,
    pub encoded_fps: f32,
    pub encode_busy_ratio: f32,
    pub points: usize,
}

/// Tracks outbound delivery vs encode rate once remote viewers actively want the video.
///
/// The first snapshot sets the baseline so startup frames are never counted as 0; duplicate or
/// sub-second polls of the same producer snapshot are ignored; counter resets (source reconfigure)
/// restart the baseline cleanly.
#[derive(Default)]
pub(super) struct OutboundFpsHistory {
    last: Option<OutboundCounter>,
    samples: VecDeque<OutboundFpsSample>,
}

impl OutboundFpsHistory {
    pub(super) fn reset(&mut self) {
        self.last = None;
        self.samples.clear();
    }

    pub(super) fn record(&mut self, current: OutboundCounter) -> bool {
        let Some(prev) = self.last else {
            self.last = Some(current);
            return false;
        };
        let Some(elapsed) = current.at.checked_duration_since(prev.at) else {
            self.reset();
            self.last = Some(current);
            return false;
        };
        if elapsed < MIN_SAMPLE_STEP {
            return false;
        }
        if current.delivered < prev.delivered
            || current.encoded < prev.encoded
            || current.encode_busy_us < prev.encode_busy_us
        {
            self.reset();
            self.last = Some(current);
            return false;
        }
        let secs = elapsed.as_secs_f32();
        let sample = OutboundFpsSample {
            delivered_fps: (current.delivered - prev.delivered) as f32 / secs,
            encoded_fps: (current.encoded - prev.encoded) as f32 / secs,
            encode_busy_ratio: (current.encode_busy_us - prev.encode_busy_us) as f32
                / (secs * 1_000_000.0),
        };
        self.last = Some(current);
        self.samples.push_back(sample);
        while self.samples.len() > 30 {
            self.samples.pop_front();
        }
        true
    }

    pub(super) fn windows(&self) -> Option<(OutboundFpsWindow, OutboundFpsWindow)> {
        if self.samples.len() < MIN_POINTS {
            return None;
        }
        let avg = |n: usize| {
            let take = self.samples.len().min(n);
            let (mut del, mut enc, mut busy) = (0.0f32, 0.0f32, 0.0f32);
            for s in self.samples.iter().skip(self.samples.len() - take) {
                del += s.delivered_fps;
                enc += s.encoded_fps;
                busy += s.encode_busy_ratio;
            }
            let denom = take as f32;
            OutboundFpsWindow {
                delivered_fps: del / denom,
                encoded_fps: enc / denom,
                encode_busy_ratio: busy / denom,
                points: take,
            }
        };
        let short = avg(15);
        let long = avg(30);
        (short.points >= MIN_POINTS && long.points >= MIN_POINTS).then_some((short, long))
    }
}

/// Official remote wants readiness (`822209` `STREAM_SEND_LOW_FPS` and `CAMERA_SEND_LOW_FPS`):
/// remote viewers must actively want video (`hasActiveRemoteWants`) and at least 20 seconds must
/// have passed since wants last changed to a non-zero state (`getLastNonZeroRemoteVideoSinkWantsTime`).
pub(super) fn remote_wants_ready(
    wants: dc_voice::rtc_stats::RemoteWantsState,
    now: Instant,
) -> bool {
    wants.active
        && wants
            .last_non_zero_at
            .is_none_or(|at| now.saturating_duration_since(at) >= REMOTE_WANTS_SETTLE)
}

/// Whether an outbound window is genuinely behind on pictures the source delivered.
///
/// A slow or still source (24 FPS film in a 60 FPS share, still desktop, or dark 8 FPS camera)
/// caps the floor at [`DELIVERED_KEEP_RATIO`] of what the source delivered, so encoding everything
/// delivered never warns. When a synchronous capture-encode loop (camera) spends at least
/// [`ENCODER_SATURATED_RATIO`] of wall time encoding while below `floor`, the encoder itself is
/// throttling capture and `target_fps` applies.
pub(super) fn outbound_window_low_fps(
    window: OutboundFpsWindow,
    floor: f32,
    target_fps: f32,
) -> bool {
    let effective_delivered = if window.encode_busy_ratio >= ENCODER_SATURATED_RATIO {
        window.delivered_fps.max(target_fps)
    } else {
        window.delivered_fps
    };
    let effective_floor = floor.min(effective_delivered * DELIVERED_KEEP_RATIO);
    effective_floor > 0.0 && window.encoded_fps < effective_floor
}

/// The rule for our own camera (`822209` `CAMERA_SEND_LOW_FPS`).
pub(super) fn camera_error(
    fps_windows: Option<(OutboundFpsWindow, OutboundFpsWindow)>,
    wants_ready: bool,
) -> Option<AvError> {
    if !wants_ready {
        return None;
    }
    let (short, long) = fps_windows?;
    let target = dc_media::camera::FPS as f32;
    (outbound_window_low_fps(short, CAMERA_LOW_FPS_FLOOR, target)
        || outbound_window_low_fps(long, CAMERA_LOW_FPS_FLOOR, target))
    .then_some(AvError::CameraSendLowFps)
}

/// The warnings this client raises (`iy` of module 487329) with their codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AvError {
    StreamSoundshareFailed,
    StreamSendHighPacketLoss,
    StreamViewHighPacketLoss,
    StreamViewLowFps,
    StreamSendLowFps,
    StreamBadNetworkQuality,
    CameraSendLowFps,
}

impl AvError {
    pub fn code(self) -> u32 {
        match self {
            AvError::StreamSoundshareFailed => 1001,
            AvError::StreamViewLowFps => 2002,
            AvError::StreamViewHighPacketLoss => 2003,
            AvError::StreamSendHighPacketLoss => 2004,
            AvError::StreamSendLowFps => 2005,
            AvError::StreamBadNetworkQuality => 2006,
            AvError::CameraSendLowFps => 2013,
        }
    }

    /// Official `AVError` identifier string (`487329.iy`), appended in Developer Mode (`93067`).
    pub fn av_name(self) -> &'static str {
        match self {
            AvError::StreamSoundshareFailed => "stream-soundshare-failed",
            AvError::StreamViewLowFps => "stream-view-low-fps",
            AvError::StreamViewHighPacketLoss => "stream-view-high-packet-loss",
            AvError::StreamSendHighPacketLoss => "stream-send-high-packet-loss",
            AvError::StreamSendLowFps => "stream-send-low-encode-fps",
            AvError::StreamBadNetworkQuality => "stream-send-network-quality",
            AvError::CameraSendLowFps => "camera-send-low-encode-fps",
        }
    }

    /// `r` of module 821715: soundshare (0) -> packet loss (1) -> frame rate (2) -> network quality (3).
    fn rank(self) -> u8 {
        match self {
            AvError::StreamSoundshareFailed => 0,
            AvError::StreamSendHighPacketLoss | AvError::StreamViewHighPacketLoss => 1,
            AvError::StreamViewLowFps | AvError::StreamSendLowFps | AvError::CameraSendLowFps => 2,
            AvError::StreamBadNetworkQuality => 3,
        }
    }

    /// The message of module 275731 or 289552.
    fn message(self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            AvError::StreamSoundshareFailed => SCREEN_AUDIO_UNAVAILABLE,
            #[cfg(not(target_os = "macos"))]
            AvError::StreamSoundshareFailed => dc_intl::t("9lcych"),
            AvError::StreamSendLowFps | AvError::StreamSendHighPacketLoss => dc_intl::t("1f1LHp"),
            AvError::StreamBadNetworkQuality => dc_intl::t("Ic588B"),
            AvError::StreamViewHighPacketLoss | AvError::StreamViewLowFps => dc_intl::t("BcOifw"),
            AvError::CameraSendLowFps => dc_intl::t("1NyoVt"),
        }
    }
}

/// Inputs to the outbound stream rules (`822209.q` + `921747` `get quality()`).
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SendRuleInput {
    pub windows: Option<(Accumulated, Accumulated)>,
    pub fps_windows: Option<(OutboundFpsWindow, OutboundFpsWindow)>,
    pub max_fps: Option<u32>,
    pub viewers: bool,
    pub wants_ready: bool,
    pub paused: bool,
    pub soundshare_failed: bool,
    pub bad_network_quality: bool,
}

/// The rules for an outbound stream (`822209.q` + `921747` `get quality()`).
pub(super) fn send_errors(input: SendRuleInput) -> Vec<AvError> {
    let mut out = Vec::new();
    if input.soundshare_failed {
        out.push(AvError::StreamSoundshareFailed);
    }
    if input.viewers
        && let Some((short, long)) = input.windows
        && (short.loss_rate * 100. > 10. || long.loss_rate * 100. > 10.)
    {
        out.push(AvError::StreamSendHighPacketLoss);
    }
    if input.viewers
        && input.wants_ready
        && !input.paused
        && let Some(max) = input.max_fps
        && let Some((short, long)) = input.fps_windows
    {
        let floor = low_fps_floor(max);
        let target = max as f32;
        if outbound_window_low_fps(short, floor, target)
            || outbound_window_low_fps(long, floor, target)
        {
            out.push(AvError::StreamSendLowFps);
        }
    }
    if input.bad_network_quality {
        out.push(AvError::StreamBadNetworkQuality);
    }
    out
}

/// `921747` `StreamRTCConnectionStore.getQuality() === BAD`:
/// connected, ping present, and either ping > 500 ms or outbound loss > 10%.
pub(super) fn stream_bad_network_quality(
    connected: bool,
    ping_ms: Option<u64>,
    outbound_loss_rate: Option<f32>,
) -> bool {
    connected && (ping_ms.is_some_and(|p| p > 500) || outbound_loss_rate.is_some_and(|l| l > 10.0))
}

/// The rules for a watched stream.
pub(super) fn view_errors(
    windows: Option<(Accumulated, Accumulated)>,
    max_fps: Option<u32>,
    incoming_settled: bool,
) -> Vec<AvError> {
    let mut out = Vec::new();
    let Some((short, long)) = windows else {
        return out;
    };
    if incoming_settled && let Some(max) = max_fps {
        let floor = low_fps_floor(max);
        if short.frame_rate < floor || long.frame_rate < floor {
            out.push(AvError::StreamViewLowFps);
        }
    }
    if incoming_settled && (short.loss_rate * 100. > 10. || long.loss_rate * 100. > 10.) {
        out.push(AvError::StreamViewHighPacketLoss);
    }
    out
}

/// The first warning of a stream by module 821715's order.
pub(super) fn stream_warning(errors: &[AvError]) -> Option<AvError> {
    errors.iter().copied().min_by_key(|error| error.rank())
}

/// Our own stream can be connected with no picture from the selected
/// window. Use the existing RTC sample. A quiet desktop with one picture
/// already sent, a paused share and a disabled local preview are normal.
#[derive(Default)]
struct OpeningWindow {
    pending: Option<(u64, u64, Instant)>,
}

impl OpeningWindow {
    fn candidate(
        stream: &dc_voice::rtc_stats::StreamStats,
        source: Option<dc_media::screen::SourceId>,
        viewers: bool,
    ) -> Option<(u64, u64)> {
        let dc_media::screen::SourceId::Window(handle) = source? else {
            return None;
        };
        (stream.sending
            && stream.connected
            && viewers
            && !stream.paused
            && stream.screenshare.as_ref()?.screenshare_frames == 0)
            .then_some((stream.owner_id, handle))
    }

    fn sample(&mut self, candidate: Option<(u64, u64)>, now: Instant) {
        self.pending = candidate.map(|(owner, handle)| match self.pending {
            Some(last) if (last.0, last.1) == (owner, handle) => last,
            _ => (owner, handle, now),
        });
    }

    fn waiting(&self, owner: u64, now: Instant) -> bool {
        self.pending.is_some_and(|(user, _, start)| {
            owner == user && now.saturating_duration_since(start) >= Duration::from_secs(6)
        })
    }
}

const WINDOW_WAIT_MESSAGE: &str =
    "No picture from the shared window yet. Restore it or select another window to share.";

/// The histories and the warnings they raise.
#[derive(Default)]
pub(super) struct AvErrors {
    opening: OpeningWindow,
    #[cfg(feature = "capture")]
    forced_wait: Option<u64>,
    /// By owner of the watched or sent stream (packet loss and inbound frame rate).
    history: HashMap<(u64, bool), VecDeque<Sample>>,
    /// Outbound delivery vs encode rate by owner (`0` is our camera).
    outbound_fps: HashMap<u64, OutboundFpsHistory>,
    /// When each watched stream's video began.
    since: HashMap<u64, Instant>,
    /// The warning of each stream owner, and of our camera.
    pub streams: HashMap<u64, AvError>,
    pub camera: Option<AvError>,
    sampling: bool,
    /// Capture only: warnings set by `av force`, kept over what the samples say.
    forced: HashMap<u64, AvError>,
    /// The icon whose popout is open, and when the pointer left it (the 250 ms close delay).
    hovered: Option<(String, Option<Instant>)>,
    /// Module 93067 (`isFocused`): icon toggled/focused via keyboard or click.
    focused: Option<String>,
}

impl AvErrors {
    pub(super) fn dismiss(&mut self) {
        self.hovered = None;
        self.focused = None;
    }
}

fn push(history: &mut VecDeque<Sample>, sample: Sample) {
    history.push_back(sample);
    while history.len() > 31 {
        history.pop_front();
    }
}

impl Root {
    /// Starts the once-a-second sampling while in a call.
    pub(super) fn av_errors_frame(&mut self, cx: &mut Context<Self>) {
        if self.call.is_none() || self.av_errors.sampling {
            return;
        }
        self.av_errors.sampling = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let going = this
                    .update(cx, |this, cx| {
                        if this.call.is_none() {
                            this.av_errors = Default::default();
                            return false;
                        }
                        this.av_errors_sample();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        })
        .detach();
    }

    fn av_errors_sample(&mut self) {
        let Some(call) = self.call.as_ref() else {
            return;
        };
        let snapshot = call.controls.rtc_stats();
        let me = self.stores.current_user.as_ref().map_or(0, |me| me.id);
        let now = Instant::now();
        let mut streams = HashMap::new();
        let mut window = None;
        for stream in &snapshot.streams {
            let owner = stream.owner_id;
            let bad_net = stream_bad_network_quality(
                stream.connected,
                stream.transport.ping_ms,
                stream.outbound_loss_rate,
            );
            if stream.sending {
                let viewers = self
                    .video_stream_of(owner)
                    .is_some_and(|info| !info.viewer_ids.is_empty());
                let started = self.own_started();
                if owner == me {
                    window = OpeningWindow::candidate(
                        stream,
                        started.as_ref().and_then(|s| s.screen_id()),
                        viewers,
                    );
                }
                let max = started.map(|started| started.quality.1);
                let wants_ready = remote_wants_ready(stream.remote_video_wants, now);
                let wins = if let Some(video) = stream.outbound.video.as_ref() {
                    let history = self.av_errors.history.entry((owner, true)).or_default();
                    push(
                        history,
                        Sample {
                            packets: video.packets_sent,
                            lost: video.packets_lost,
                            fps: video.fps_encoded as f32,
                        },
                    );
                    windows(history)
                } else {
                    None
                };
                let fps_history = self.av_errors.outbound_fps.entry(owner).or_default();
                let actively_wanted =
                    stream.connected && viewers && !stream.paused && stream.remote_video_wants.active;
                let fps_windows = if actively_wanted
                    && let Some(video) = stream.outbound.video.as_ref()
                    && let Some(at) = video.sampled_at
                {
                    fps_history.record(OutboundCounter {
                        delivered: video.frames_delivered,
                        encoded: video.frames_encoded,
                        encode_busy_us: video.encode_busy_us,
                        at,
                    });
                    fps_history.windows()
                } else {
                    fps_history.reset();
                    None
                };
                let errors = send_errors(SendRuleInput {
                    windows: wins,
                    fps_windows,
                    max_fps: max,
                    viewers,
                    wants_ready,
                    paused: stream.paused,
                    soundshare_failed: stream.soundshare_failed,
                    bad_network_quality: bad_net,
                });
                if let Some(error) = stream_warning(&errors) {
                    streams.insert(owner, error);
                }
            } else if owner != me {
                let mut errors = if let Some(video) = stream
                    .inbound
                    .get(&owner)
                    .and_then(|user| user.video.as_ref())
                {
                    let max = self.video_stream_max_fps(owner);
                    let since = *self.av_errors.since.entry(owner).or_insert(now);
                    let history = self.av_errors.history.entry((owner, false)).or_default();
                    push(
                        history,
                        Sample {
                            packets: video.packets_received,
                            lost: video.packets_lost,
                            fps: video.fps_decoded as f32,
                        },
                    );
                    view_errors(
                        windows(history),
                        max,
                        now.duration_since(since) > INCOMING_SETTLE,
                    )
                } else {
                    Vec::new()
                };
                if bad_net {
                    errors.push(AvError::StreamBadNetworkQuality);
                }
                if let Some(error) = stream_warning(&errors) {
                    streams.insert(owner, error);
                }
            }
        }
        // Our camera: under 10 frames a second when remote viewers want it and the encoder/pacer is behind.
        let camera_wants_ready = remote_wants_ready(snapshot.remote_video_wants, now);
        let camera_active =
            call.camera && snapshot.connected && snapshot.remote_video_wants.active;
        self.av_errors.camera = None;
        if camera_active
            && let Some(video) = snapshot.outbound.video.as_ref()
            && let Some(at) = video.sampled_at
        {
            let fps_history = self.av_errors.outbound_fps.entry(0).or_default();
            fps_history.record(OutboundCounter {
                delivered: video.frames_delivered,
                encoded: video.frames_encoded,
                encode_busy_us: video.encode_busy_us,
                at,
            });
            self.av_errors.camera = camera_error(fps_history.windows(), camera_wants_ready);
        } else {
            self.av_errors.outbound_fps.remove(&0);
        }
        let live: Vec<u64> = snapshot.streams.iter().map(|s| s.owner_id).collect();
        self.av_errors
            .history
            .retain(|(owner, _), _| live.contains(owner));
        self.av_errors
            .outbound_fps
            .retain(|owner, _| *owner == 0 || live.contains(owner));
        self.av_errors.since.retain(|owner, _| live.contains(owner));
        for (owner, error) in &self.av_errors.forced {
            if *owner == 0 {
                self.av_errors.camera = Some(*error);
            } else {
                streams.insert(*owner, *error);
            }
        }
        self.av_errors.opening.sample(window, now);
        self.av_errors.streams = streams;
    }

    /// The most frames a second a watched stream says it sends (`maxFrameRate` of its quality).
    fn video_stream_max_fps(&self, owner: u64) -> Option<u32> {
        self.video_stream_of(owner)
            .and_then(|info| info.label)
            .and_then(|label| {
                label
                    .split_whitespace()
                    .find_map(|part| part.strip_suffix("FPS").and_then(|n| n.parse().ok()))
            })
    }

    /// The warning icon of a stream's (or our camera's, `owner` 0) tile or header, when it has a warning.
    pub(super) fn av_warning_icon(
        &self,
        owner: u64,
        place: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let error = if owner == 0 {
            self.av_errors.camera
        } else {
            self.av_errors.streams.get(&owner).copied()
        };
        let waiting = self.av_errors.opening.waiting(owner, Instant::now());
        #[cfg(feature = "capture")]
        let waiting = waiting || self.av_errors.forced_wait == Some(owner);
        if error.is_none() && !waiting {
            return None;
        }
        let key = format!("av-warning-{place}-{owner}");
        let hovered = self.av_errors.hovered.as_ref().is_some_and(|(open, left)| {
            *open == key && left.is_none_or(|left| left.elapsed() < Duration::from_millis(250))
        });
        let focused = self.av_errors.focused.as_deref() == Some(key.as_str());
        let open = hovered || focused;
        let hover_key = key.clone();
        let popout_hover_key = key.clone();
        let focus_key = key.clone();
        // A missing opening picture is a local hint. There is no Discord
        // error number or help article for it.
        let (line, mut aria_label) = if let Some(error) = error {
            let message = error.message();
            let code = error.code();
            let dev_suffix = self
                .developer_mode()
                .then(|| format!(" ({})", error.av_name()));
            let line = dc_intl::format_runs(
                "If5Q0h",
                &[
                    ("errorCode", (code as f64).into()),
                    ("helpDeskURL", CODES_ARTICLE.into()),
                ],
            );
            let mut line: String = line.into_iter().map(|(run, _)| run).collect();
            if let Some(suffix) = &dev_suffix {
                line.push_str(suffix);
            }
            let aria_code = dc_intl::format("ejOT95", &[("errorCode", (code as f64).into())]);
            let mut aria_label = format!("{message} {aria_code}");
            if let Some(suffix) = &dev_suffix {
                aria_label.push_str(suffix);
            }
            (Some(line), aria_label)
        } else {
            (None, String::new())
        };
        if waiting {
            if !aria_label.is_empty() {
                aria_label.push(' ');
            }
            aria_label.push_str(dc_intl::tr(WINDOW_WAIT_MESSAGE));
        }
        // Module 93067 (`popout_0_PsGx`): 200px popout 8px below icon with a transparent hover
        // bridge (`top: 20px, pt: 8px`) so pointer transit never flickers, plus `--shadow-high`.
        let popout = open.then(|| {
            // Video tiles clip their content. Put the warning on the
            // call's popout layer, including its transparent hover bridge.
            let body = div()
                .id(SharedString::from(format!("{key}-popout-bridge")))
                .occlude()
                .w(px(200.))
                .pt(px(8.))
                .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
                .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                    if *inside {
                        this.av_errors.hovered = Some((popout_hover_key.clone(), None));
                    } else if let Some((open, left)) = this.av_errors.hovered.as_mut()
                        && *open == popout_hover_key
                    {
                        *left = Some(Instant::now());
                        cx.spawn(async move |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(260))
                                .await;
                            let _ = this.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(200.))
                        .py(px(8.))
                        .px(px(12.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .bg(color("--background-surface-high"))
                        .shadow_lg()
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .text_color(color("--text-default"))
                        .when(waiting, |this| this.child(div().child(dc_intl::tr(WINDOW_WAIT_MESSAGE))))
                        .when_some(error, |this, error| {
                            this.child(
                                div()
                                    .when(waiting, |label| label.mt(px(8.)))
                                    .child(error.message()),
                            )
                        })
                        .when_some(line, |this, line| {
                            this.child(
                                div()
                                    .id(SharedString::from(format!("{key}-code")))
                                    .mt(px(8.))
                                    .text_size(px(14.))
                                    .line_height(px(18.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(color("--text-muted"))
                                    .cursor_pointer()
                                    .child(line)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.follow_link(CODES_ARTICLE, "", cx);
                                    })),
                            )
                        }),
                );
            div().absolute().top(px(20.)).left(px(10.)).size_0().child(
                gpui::deferred(
                    gpui::anchored()
                        .position_mode(gpui::AnchoredPositionMode::Local)
                        .anchor(gpui::Anchor::TopCenter)
                        .snap_to_window_with_margin(px(8.))
                        .child(body),
                )
                .with_priority(2),
            )
        });
        Some(
            div()
                .id(SharedString::from(key.clone()))
                .relative()
                .size(px(20.))
                .flex_none()
                .cursor_pointer()
                .aria_label(aria_label)
                .child(icon("shop_circle_error", 20., "--yellow-300"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if this.av_errors.focused.as_deref() == Some(focus_key.as_str()) {
                        this.av_errors.focused = None;
                    } else {
                        this.av_errors.focused = Some(focus_key.clone());
                    }
                    cx.notify();
                }))
                .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                    if *inside {
                        this.av_errors.hovered = Some((hover_key.clone(), None));
                    } else if let Some((open, left)) = this.av_errors.hovered.as_mut()
                        && *open == hover_key
                    {
                        *left = Some(Instant::now());
                        cx.spawn(async move |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(260))
                                .await;
                            let _ = this.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    }
                    cx.notify();
                }))
                .children(popout)
                .into_any_element(),
        )
    }

    /// Capture only: the owner of the focused tile.
    #[cfg(feature = "capture")]
    pub(crate) fn focused_tile_owner(&self) -> Option<u64> {
        self.vv.focus.tile.map(|(owner, _)| owner)
    }

    /// Capture only: `av state` names the warnings, `av force <owner|camera> <code>` raises one by hand.
    #[cfg(feature = "capture")]
    pub(crate) fn script_av(&mut self, words: &[&str], cx: &mut Context<Self>) -> String {
        match words {
            ["state"] => format!(
                "streams {:?} camera {:?}",
                self.av_errors.streams.values().collect::<Vec<_>>(),
                self.av_errors.camera
            ),
            ["window-wait", owner] => {
                self.av_errors.forced_wait = owner.parse::<u64>().ok().filter(|id| *id != 0);
                cx.notify();
                format!("waiting {:?}", self.av_errors.forced_wait)
            }
            ["force", who, code] => {
                let error = match *code {
                    "1001" => AvError::StreamSoundshareFailed,
                    "2002" => AvError::StreamViewLowFps,
                    "2003" => AvError::StreamViewHighPacketLoss,
                    "2004" => AvError::StreamSendHighPacketLoss,
                    "2005" => AvError::StreamSendLowFps,
                    "2006" => AvError::StreamBadNetworkQuality,
                    "2013" => AvError::CameraSendLowFps,
                    _ => return "codes: 1001 2002 2003 2004 2005 2006 2013".to_owned(),
                };
                let owner = if *who == "camera" {
                    Some(0)
                } else if *who == "focused" {
                    self.focused_tile_owner()
                } else {
                    who.parse::<u64>().ok()
                };
                if let Some(owner) = owner {
                    self.av_errors.forced.insert(owner, error);
                    if owner == 0 {
                        self.av_errors.camera = Some(error);
                    } else {
                        self.av_errors.streams.insert(owner, error);
                    }
                }
                cx.notify();
                "forced".to_owned()
            }
            _ => "usage: av state | av force <owner|camera> <code>".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history(samples: &[(u64, u64, f32)]) -> VecDeque<Sample> {
        samples
            .iter()
            .map(|&(packets, lost, fps)| Sample { packets, lost, fps })
            .collect()
    }

    #[test]
    fn waiting_for_a_window_requires_the_same_live_empty_source_with_viewers() {
        use dc_media::screen::SourceId;
        use dc_voice::rtc_stats::StreamStats;
        let window = Some(SourceId::Window(42));
        let mut stream = StreamStats {
            owner_id: 31,
            connected: true,
            sending: true,
            screenshare: Some(Default::default()),
            ..Default::default()
        };
        let mut watch = OpeningWindow::default();
        let start = Instant::now();
        let later = |s| start + Duration::from_secs(s);
        let source = OpeningWindow::candidate(&stream, window, true);
        assert_eq!(source, Some((31, 42)));
        watch.sample(source, start);
        watch.sample(source, later(4));
        assert!(!watch.waiting(31, later(5)));
        assert!(!watch.waiting(32, later(7)));
        assert!(watch.waiting(31, later(6)));
        watch.sample(Some((31, 43)), later(7));
        assert!(!watch.waiting(31, later(9)));
        assert_eq!(OpeningWindow::candidate(&stream, window, false), None);
        assert_eq!(
            OpeningWindow::candidate(&stream, Some(SourceId::Display(42)), true),
            None
        );
        stream.paused = true;
        assert_eq!(OpeningWindow::candidate(&stream, window, true), None);
        stream.paused = false;
        stream.screenshare.as_mut().unwrap().screenshare_frames = 1;
        watch.sample(OpeningWindow::candidate(&stream, window, true), later(12));
        assert!(!watch.waiting(31, later(20)));
        stream.screenshare = None;
        assert_eq!(OpeningWindow::candidate(&stream, window, true), None);
    }

    #[test]
    fn windows_need_fifteen_samples_and_compare_against_the_sample_before() {
        let few = history(&[(10, 0, 30.); 14]);
        assert_eq!(windows(&few), None);
        let samples: Vec<(u64, u64, f32)> = (1..=31).map(|i| (i * 100, i * 2, 30.)).collect();
        let full = history(&samples);
        let (short, long) = windows(&full).unwrap();
        assert_eq!((short.points, long.points), (15, 30));
        // 1500 packets and 30 lost in the short window: under 2%.
        assert!((short.loss_rate - 30. / 1530.).abs() < 1e-6);
        assert!((long.loss_rate - 60. / 3060.).abs() < 1e-6);
    }

    #[test]
    fn view_rules_follow_the_floors_and_the_ten_percent_loss() {
        assert_eq!(low_fps_floor(5), 3.);
        assert_eq!(low_fps_floor(15), 8.);
        assert_eq!(low_fps_floor(30), 15.);
        assert_eq!(low_fps_floor(60), 30.);
        let ok = Accumulated {
            frame_rate: 29.,
            loss_rate: 0.01,
            points: 15,
        };
        let slow = Accumulated {
            frame_rate: 10.,
            ..ok
        };
        let lossy = Accumulated {
            loss_rate: 0.2,
            ..ok
        };
        assert!(view_errors(Some((ok, ok)), Some(30), true).is_empty());
        assert_eq!(
            view_errors(Some((slow, ok)), Some(30), true),
            vec![AvError::StreamViewLowFps]
        );
        // Not before incoming video has been on for ten seconds.
        assert!(view_errors(Some((slow, lossy)), Some(30), false).is_empty());
        let both = view_errors(Some((slow, lossy)), Some(30), true);
        assert_eq!(
            stream_warning(&both),
            Some(AvError::StreamViewHighPacketLoss)
        );
    }

    #[test]
    fn send_rules_and_priority_match_module_821715_and_275731() {
        let ok = Accumulated {
            frame_rate: 60.,
            loss_rate: 0.01,
            points: 15,
        };
        let lossy = Accumulated {
            loss_rate: 0.15,
            ..ok
        };
        let fps_ok = OutboundFpsWindow {
            delivered_fps: 60.,
            encoded_fps: 60.,
            encode_busy_ratio: 0.,
            points: 15,
        };
        let fps_slow = OutboundFpsWindow {
            delivered_fps: 60.,
            encoded_fps: 12.,
            encode_busy_ratio: 0.,
            points: 15,
        };
        // Paused stream suppresses StreamSendLowFps (2005) while preserving loss/soundshare/network.
        let paused_slow = send_errors(SendRuleInput {
            windows: Some((ok, ok)),
            fps_windows: Some((fps_slow, fps_ok)),
            max_fps: Some(60),
            viewers: true,
            wants_ready: true,
            paused: true,
            ..Default::default()
        });
        assert!(paused_slow.is_empty());

        // Priority order: 1001 (soundshare) -> 2004 (loss) -> 2005 (fps) -> 2006 (network).
        let all = send_errors(SendRuleInput {
            windows: Some((ok, lossy)),
            fps_windows: Some((fps_slow, fps_ok)),
            max_fps: Some(60),
            viewers: true,
            wants_ready: true,
            soundshare_failed: true,
            bad_network_quality: true,
            ..Default::default()
        });
        assert_eq!(stream_warning(&all), Some(AvError::StreamSoundshareFailed));

        let no_sound = send_errors(SendRuleInput {
            windows: Some((ok, lossy)),
            fps_windows: Some((fps_slow, fps_ok)),
            max_fps: Some(60),
            viewers: true,
            wants_ready: true,
            bad_network_quality: true,
            ..Default::default()
        });
        assert_eq!(
            stream_warning(&no_sound),
            Some(AvError::StreamSendHighPacketLoss)
        );

        let fps_and_net = send_errors(SendRuleInput {
            windows: Some((ok, ok)),
            fps_windows: Some((fps_slow, fps_ok)),
            max_fps: Some(60),
            viewers: true,
            wants_ready: true,
            bad_network_quality: true,
            ..Default::default()
        });
        assert_eq!(
            stream_warning(&fps_and_net),
            Some(AvError::StreamSendLowFps)
        );

        let net_only = send_errors(SendRuleInput {
            windows: Some((ok, ok)),
            fps_windows: Some((fps_ok, fps_ok)),
            max_fps: Some(60),
            viewers: true,
            wants_ready: true,
            bad_network_quality: true,
            ..Default::default()
        });
        assert_eq!(
            stream_warning(&net_only),
            Some(AvError::StreamBadNetworkQuality)
        );

        // 921747 BAD network quality check: connected + (ping > 500 || outbound loss > 10%).
        assert!(!stream_bad_network_quality(false, Some(900), Some(20.0)));
        assert!(!stream_bad_network_quality(true, Some(500), Some(10.0)));
        assert!(stream_bad_network_quality(true, Some(501), Some(0.0)));
        assert!(stream_bad_network_quality(true, Some(40), Some(10.5)));

        assert_eq!(AvError::StreamSoundshareFailed.code(), 1001);
        assert_eq!(AvError::StreamSendHighPacketLoss.code(), 2004);
        assert_eq!(AvError::StreamBadNetworkQuality.code(), 2006);
        assert_eq!(
            AvError::StreamSoundshareFailed.av_name(),
            "stream-soundshare-failed"
        );
        // Module 93067 intl keys (`ejOT95`, `If5Q0h`) + Help Center URL.
        assert!(dc_intl::has_key("ejOT95"));
        assert!(dc_intl::has_key("If5Q0h"));
        assert!(CODES_ARTICLE.ends_with("30952914470807"));
    }

    fn feed_outbound(
        start: Instant,
        seconds: u64,
        delivered_per_sec: u64,
        encoded_per_sec: u64,
        encode_busy_us_per_sec: u64,
    ) -> OutboundFpsHistory {
        let mut hist = OutboundFpsHistory::default();
        for s in 0..=seconds {
            hist.record(OutboundCounter {
                delivered: s * delivered_per_sec,
                encoded: s * encoded_per_sec,
                encode_busy_us: s * encode_busy_us_per_sec,
                at: start + Duration::from_secs(s),
            });
        }
        hist
    }

    #[test]
    fn slow_or_still_sources_and_hidden_viewers_do_not_warn_while_slow_encoder_does() {
        use dc_voice::rtc_stats::RemoteWantsState;

        let t0 = Instant::now();
        let settled_at = t0 + Duration::from_secs(20);
        let settled_wants = RemoteWantsState {
            active: true,
            last_non_zero_at: Some(t0),
        };
        assert!(!remote_wants_ready(
            settled_wants,
            t0 + Duration::from_secs(19)
        ));
        assert!(remote_wants_ready(settled_wants, settled_at));

        // 1. Film at 24 FPS in a 60 FPS share: 24 delivered, 24 encoded -> no warning.
        let film = feed_outbound(t0, 20, 24, 24, 0);
        assert!(
            send_errors(SendRuleInput {
                fps_windows: film.windows(),
                max_fps: Some(60),
                viewers: true,
                wants_ready: remote_wants_ready(settled_wants, settled_at),
                ..Default::default()
            })
            .is_empty(),
            "24 FPS film in 60 FPS share must not warn"
        );

        // 2. Still desktop in a 60 FPS share: 0 delivered, 2 FPS idle repeats -> no warning.
        let still = feed_outbound(t0, 20, 0, 2, 0);
        assert!(
            send_errors(SendRuleInput {
                fps_windows: still.windows(),
                max_fps: Some(60),
                viewers: true,
                wants_ready: remote_wants_ready(settled_wants, settled_at),
                ..Default::default()
            })
            .is_empty(),
            "still desktop must not warn"
        );

        // 3. Dark camera delivering 8 FPS (all 8 encoded, low encode busy time) -> no warning.
        let dark_cam = feed_outbound(t0, 20, 8, 8, 24_000);
        assert_eq!(
            camera_error(
                dark_cam.windows(),
                remote_wants_ready(settled_wants, settled_at)
            ),
            None,
            "dark camera at 8 FPS must not warn"
        );

        // 4. Viewer who hides the video (remote wants inactive) -> no warning for stream or camera.
        let hidden_wants = RemoteWantsState {
            active: false,
            last_non_zero_at: Some(t0),
        };
        assert!(!remote_wants_ready(hidden_wants, settled_at));
        let slow = feed_outbound(t0, 20, 60, 12, 0);
        assert!(
            send_errors(SendRuleInput {
                fps_windows: slow.windows(),
                max_fps: Some(60),
                viewers: true,
                wants_ready: remote_wants_ready(hidden_wants, settled_at),
                ..Default::default()
            })
            .is_empty(),
            "viewer hiding video must not warn"
        );
        assert_eq!(
            camera_error(
                slow.windows(),
                remote_wants_ready(hidden_wants, settled_at)
            ),
            None
        );

        // 5. Real slow encoder on a 60 FPS share (60 delivered, 12 encoded) -> must warn (2005).
        assert_eq!(
            send_errors(SendRuleInput {
                fps_windows: slow.windows(),
                max_fps: Some(60),
                viewers: true,
                wants_ready: remote_wants_ready(settled_wants, settled_at),
                ..Default::default()
            }),
            vec![AvError::StreamSendLowFps]
        );

        // 6. Camera held back by server limit / pacer (30 delivered, 8 encoded) -> must warn (2013).
        let limited_cam = feed_outbound(t0, 20, 30, 8, 24_000);
        assert_eq!(
            camera_error(
                limited_cam.windows(),
                remote_wants_ready(settled_wants, settled_at)
            ),
            Some(AvError::CameraSendLowFps)
        );

        // 7. Camera throttled synchronously by a slow encoder (8 delivered, 8 encoded, 95% busy) -> must warn (2013).
        let slow_cam_enc = feed_outbound(t0, 20, 8, 8, 950_000);
        assert_eq!(
            camera_error(
                slow_cam_enc.windows(),
                remote_wants_ready(settled_wants, settled_at)
            ),
            Some(AvError::CameraSendLowFps)
        );

        // 8. 20-second grace after remote wants become non-zero suppresses low-FPS warning.
        assert!(
            send_errors(SendRuleInput {
                fps_windows: slow.windows(),
                max_fps: Some(60),
                viewers: true,
                wants_ready: remote_wants_ready(settled_wants, t0 + Duration::from_secs(19)),
                ..Default::default()
            })
            .is_empty()
        );
    }

    #[test]
    fn outbound_history_skips_startup_baseline_duplicate_polls_and_counter_resets() {
        let t0 = Instant::now();
        let mut hist = OutboundFpsHistory::default();

        // Startup baseline carries pre-viewer delivered frames; first tick must not emit a sample.
        assert!(!hist.record(OutboundCounter {
            delivered: 300,
            encoded: 0,
            encode_busy_us: 0,
            at: t0,
        }));
        assert_eq!(hist.windows(), None);

        // Duplicate poll at the exact same producer timestamp and sub-second poll (< 500 ms) are ignored.
        assert!(!hist.record(OutboundCounter {
            delivered: 300,
            encoded: 0,
            encode_busy_us: 0,
            at: t0,
        }));
        assert!(!hist.record(OutboundCounter {
            delivered: 310,
            encoded: 10,
            encode_busy_us: 0,
            at: t0 + Duration::from_millis(250),
        }));

        // 15 real 1-second intervals at 60/60 produce a valid window without counting the 300 startup frames.
        for s in 1..=15u64 {
            assert!(hist.record(OutboundCounter {
                delivered: 300 + s * 60,
                encoded: s * 60,
                encode_busy_us: 0,
                at: t0 + Duration::from_secs(s),
            }));
        }
        let (short, long) = hist.windows().expect("15 samples form both windows");
        assert!((short.delivered_fps - 60.).abs() < 1e-3);
        assert!((short.encoded_fps - 60.).abs() < 1e-3);
        assert_eq!((short.points, long.points), (15, 15));

        // Counter decrease (e.g. source/encoder replaced) resets cleanly instead of underflowing.
        assert!(!hist.record(OutboundCounter {
            delivered: 10,
            encoded: 10,
            encode_busy_us: 0,
            at: t0 + Duration::from_secs(16),
        }));
        assert_eq!(hist.windows(), None);
    }
}
