//! One voice connection: control socket, UDP media, DAVE, Opus, mixer and audio devices.
//!
//! Adapted from Serein `crates/discord-voice/src/transport.rs` (`run_inner`, `send`,
//! `json_send`, `UdpFailures`, `transient_receive`, `negotiation_timeout`), MIT OR
//! Apache-2.0. Changes: cameras in the call (send with viewer RTCP honoured, receive with NACK/PLI
//! and one decoder thread per source; no diagnostics), protocol URL `v=9` with `channel_id` in IDENTIFY and RESUME, op 16 after
//! READY on server version 6+, a 20 s HELLO timeout, AES-256-GCM preferred over XChaCha20,
//! Origin/User-Agent of the pinned build on the socket, audio devices owned by the session,
//! and app-facing events in place of Serein's `Status`.
use crate::prefs;
use crate::{
    DisconnectReason, Event, Frame, RtcState, activity,
    audio::Audio,
    capture::{Captured, SendPacer, Step},
    clock,
    dave::{Dave, DecryptFailure, PrepareOutcome},
    playout::CallPlayout,
    rtc_stats::{
        CameraStats, InboundAudioStats, InboundUserStats, InboundVideoStats, OutboundAudioStats,
        OutboundStats, OutboundVideoStats, RemoteWantsTracker, RtcStatsSnapshot, RtcStatsStore,
        TransportStats,
    },
    rtp::{self, MAX_PACKET, Mode, Transport},
    signal::{self, CLOSE_DISCONNECTED, CodecTable, Context, DaveAt, Ids, MAX_SIGNAL, VideoCodec},
    video::{
        RemoteFrame, VideoHub, VideoSource,
        receive::{self, Decoders, Receivers},
        sender::{CALL_START_BITRATE, VideoSender},
    },
};
use dc_media::{
    EncodedFrame,
    camera::{self, Camera, CameraFrame},
};
use dc_proto::voice_op::{VoiceOp, close};
use futures_util::{SinkExt, StreamExt};
use opus2::{Application, Bitrate, Channels, Encoder, SoftClip};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc as std_mpsc,
    },
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    sync::{mpsc, watch},
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        protocol::{WebSocketConfig, frame::coding::CloseCode},
    },
};
use tracing::{debug, info, warn};
use zeroize::Zeroizing;

pub(crate) type Socket = WebSocketStream<dc_http::Upgraded>;

/// Time a sole member gives the roster announcement before waiting for a peer (Serein).
pub(crate) const PEER_GRACE: Duration = Duration::from_millis(500);
/// HELLO timeout of the pinned build (`tools/voice-notes.md`).
pub(crate) const HELLO_TIMEOUT: Duration = Duration::from_secs(20);
/// Serein's bound for reaching a secured call, and for recovering one after a change.
pub(crate) const NEGOTIATION: Duration = Duration::from_secs(90);
pub(crate) const RENEGOTIATION: Duration = Duration::from_secs(30);
/// Sustained UDP send outage before attempting socket rebind / failing (`921747.js`: UDP is lossy
/// and transient routing/Wi-Fi blips must never drop an active call).
const UDP_OUTAGE: Duration = Duration::from_secs(30);
/// Minimum consecutive UDP send errors across [`UDP_OUTAGE`] so two isolated 5 s keepalives never kill a call.
const UDP_MIN_FAILURES: u32 = 10;
pub(crate) const UDP_KEEPALIVE: Duration = Duration::from_secs(5);
pub(crate) const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
/// Interval between UDP IP discovery retransmissions so a single lost packet never hangs discovery.
const DISCOVERY_RETRY: Duration = Duration::from_millis(400);
/// The interval in the first [`DISCOVERY_EAGER`]. The server often leaves the first request unanswered, which with
/// [`DISCOVERY_RETRY`] alone made each connection wait 400 ms longer; a request is 74 bytes. Our own rule.
const DISCOVERY_RETRY_EAGER: Duration = Duration::from_millis(50);
const DISCOVERY_EAGER: Duration = Duration::from_millis(400);

/// The wait before the discovery request is sent again, `elapsed` after the first one.
pub(crate) fn discovery_retry(elapsed: Duration) -> Duration {
    if elapsed < DISCOVERY_EAGER {
        DISCOVERY_RETRY_EAGER
    } else {
        DISCOVERY_RETRY
    }
}
/// `RTCControlSocket` (`921747.js` `class eJ`): `backoff.fails > 3` allows 4 consecutive resume attempts.
pub(crate) const MAX_RESUMES: u8 = 4;
/// `RTCControlSocket` (`921747.js` `e$ = 1 minute`): maximum elapsed time since last healthy ACK for resume.
pub(crate) const RESUME_WINDOW: Duration = Duration::from_secs(60);
/// `reconnectInterval = 6e4` of module 31595, the transport option the official client hands its media engine (and
/// never changes): with no datagram received for this long, the UDP socket is rebound (`fastUdpReconnect`).
pub(crate) const UDP_RECONNECT_INTERVAL: Duration = Duration::from_secs(60);

/// What the heartbeat timer does at a wake (`startHeartbeater` and `expeditedHeartbeat` of module 921747).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Beat {
    /// Nothing is due.
    Wait,
    /// An interval passed while an expedited heartbeat is pending: the regular tick neither sends nor times out.
    Skip,
    /// An interval passed with the last heartbeat acknowledged: send the next.
    Send,
    /// The last heartbeat was not acknowledged by the next tick, or by the expedited deadline: the socket is dead
    /// (`handleHeartbeatTimeout`, then a resume after the backoff).
    TimedOut,
}

pub(crate) fn beat(
    now: Instant,
    next_tick: Instant,
    awaiting_ack: bool,
    expedited: Option<Instant>,
) -> Beat {
    if let Some(deadline) = expedited {
        if now >= deadline && awaiting_ack {
            return Beat::TimedOut;
        }
        return if now >= next_tick {
            Beat::Skip
        } else {
            Beat::Wait
        };
    }
    if now < next_tick {
        Beat::Wait
    } else if awaiting_ack {
        Beat::TimedOut
    } else {
        Beat::Send
    }
}

/// `RTCControlSocket` (`921747.js` `backoff = new Backoff(1000, 5000)`): jittered exponential delay
/// for control WebSocket resume retries (1s -> 2s -> 4s -> 5s).
pub(crate) fn ws_resume_backoff(attempt: u8) -> Duration {
    let base_ms = (1000u64 << attempt.min(3)).min(5000);
    let jitter = 0.75 + rand::random::<f64>() * 0.5;
    Duration::from_millis(((base_ms as f64) * jitter).round().clamp(500.0, 5000.0) as u64)
}

/// Close codes that allow resuming the existing media session in place instead of tearing down UDP and DAVE.
/// `RTCControlSocket.handleClose` (`921747.js`) stops resuming on `4004`, `4006`, `4011` and `4015` only. `4014`
/// is not in the bundle at all (the official client treats it as any other code and tries a resume); it is Discord's
/// documented "disconnected" (kicked, moved, channel deleted), and this client stops on it as Serein does, so the
/// app can tell a move from a kick. `4800` to `4805` are the client's own codes and never come from the server.
pub(crate) fn close_code_is_resumable(code: u16) -> bool {
    !matches!(
        code,
        close::AUTHENTICATION_FAILED
            | close::INVALID_SESSION
            | close::SERVER_NOT_FOUND
            | CLOSE_DISCONNECTED
            | close::SERVER_CRASH
            | 4800..=4805
    )
}

/// 2 MiB UDP send/receive socket buffers prevent Windows' default 64 KiB AFD buffer from dropping video
/// keyframes or starving voice packets during concurrent Go Live screen sharing and viewing.
const UDP_SOCKET_BUFFER_BYTES: usize = 2 * 1024 * 1024;

pub(crate) fn tune_udp_socket(socket: &UdpSocket) {
    let sock_ref = socket2::SockRef::from(socket);
    let _ = sock_ref.set_send_buffer_size(UDP_SOCKET_BUFFER_BYTES);
    let _ = sock_ref.set_recv_buffer_size(UDP_SOCKET_BUFFER_BYTES);
}

/// `fastUdpReconnect` (`921747.js` `_handleResuming`): rebinds and reconnects the local UDP socket
/// after a network/route blip while keeping the existing SRTP/AEAD transport key and DAVE epoch intact.
pub(crate) async fn rebind_udp(peer: SocketAddr) -> Option<UdpSocket> {
    let bind_addr = if peer.is_ipv4() {
        "0.0.0.0:0"
    } else {
        "[::]:0"
    };
    let socket = UdpSocket::bind(bind_addr).await.ok()?;
    tune_udp_socket(&socket);
    socket.connect(peer).await.ok()?;
    Some(socket)
}

pub(crate) struct Credentials {
    pub endpoint: String,
    pub token: Zeroizing<String>,
    pub session_id: Zeroizing<String>,
    pub server_id: u64,
    pub channel_id: u64,
    pub user_id: u64,
    pub stage: bool,
    pub rtc_connection_id: String,
    pub report_no_route: bool,
}
impl Credentials {
    fn ids(&self) -> Ids<'_> {
        Ids {
            server_id: self.server_id,
            channel_id: self.channel_id,
            user_id: self.user_id,
            session_id: &self.session_id,
            token: &self.token,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ControlState {
    pub self_mute: bool,
    pub self_deaf: bool,
    pub loopback: bool,
    pub disconnect: bool,
    /// Bumped when the camera wish or the video sink changed, so the loop looks at `Shared` again.
    pub video_request: u32,
    /// Bumped with each [`crate::SystemEvent`]; `system` is the latest.
    pub system_seq: u32,
    pub system: Option<crate::SystemEvent>,
}

/// What the app hands the call besides the copyable control state.
pub(crate) struct Shared {
    /// The camera wish: `Some(device id)`, empty for the default camera, `None` for off.
    pub camera: Mutex<Option<String>>,
    pub hub: VideoHub,
    /// Per-user volume (a factor, 1.0 is 100%) and local mute, as chosen in a user's menu.
    pub user_mix: Mutex<std::collections::HashMap<u64, (f32, bool)>>,
    /// Lock-free / device-pulled playout bus shared with the playback callback and watched streams.
    pub playout: Arc<CallPlayout>,
    /// Periodic WebRTC-shaped telemetry read by [`crate::Controls::rtc_stats`].
    pub rtc_stats: Arc<RtcStatsStore>,
}

impl Default for Shared {
    fn default() -> Self {
        let hub = VideoHub::new();
        let playout = Arc::new(CallPlayout::new(hub.sidechain_arc()));
        hub.attach_playout(&playout);
        Self {
            camera: Mutex::default(),
            hub,
            user_mix: Mutex::default(),
            playout,
            rtc_stats: Arc::default(),
        }
    }
}

/// Video senders announce this much; the camera encoder runs at `camera::BITRATE`.
const SINK_WANTS_INTERVAL: Duration = Duration::from_secs(5);
/// The lowest rate the camera is steered to (`videoBitrate.min` and `videoBitrateFloor` of module 731854, 150 kb/s).
const CAMERA_MIN_BITRATE: u32 = 150_000;
/// The camera's top rate (`videoBitrate.max` of module 731854, 2.5 Mb/s, at the full budget portion of the ladder):
/// `getVideoQuality` hands it as both `encodingVideoMaxBitRate` and `encodingVideoBitRate`, as a camera has no target.
/// The estimation still starts at the call's start rate; the camera encoder holds its own bounds.
const CAMERA_MAX_BITRATE: u32 = 2_500_000;

pub(crate) async fn send(ws: &mut Socket, message: Message) -> Result<(), &'static str> {
    timeout(Duration::from_secs(5), ws.send(message))
        .await
        .map_err(|_| "Voice signaling write timed out")?
        .map_err(|_| "Voice signaling disconnected")
}
pub(crate) async fn text(ws: &mut Socket, value: String) -> Result<(), &'static str> {
    send(ws, Message::Text(value.into())).await
}

/// Sends a WebSocket message if the control socket is open; when the media transport is already up,
/// a write error drops the socket and schedules an in-place resume (`921747.js`) instead of ending the call.
pub(crate) async fn send_or_resume(
    ws: &mut Option<Socket>,
    reconnect: &mut Option<&'static str>,
    has_transport: bool,
    message: Message,
) -> Result<(), &'static str> {
    let Some(sock) = ws.as_mut() else {
        return Ok(());
    };
    match send(sock, message).await {
        Ok(()) => Ok(()),
        Err(err) if has_transport => {
            *ws = None;
            if reconnect.is_none() {
                *reconnect = Some(err);
            }
            Ok(())
        }
        Err(err) => Err(err),
    }
}

pub(crate) async fn text_or_resume(
    ws: &mut Option<Socket>,
    reconnect: &mut Option<&'static str>,
    has_transport: bool,
    value: String,
) -> Result<(), &'static str> {
    send_or_resume(ws, reconnect, has_transport, Message::Text(value.into())).await
}

/// `disconnectForRefusedDaveDowngrade` (4804) and `disconnectForInvalidDaveMessage` (4805) of module 921747: the
/// control socket closes with the code and the connection ends with it.
pub(crate) async fn refuse(ws: &mut Option<Socket>, code: u16, at: &str) -> DisconnectReason {
    if code == close::DAVE_DOWNGRADE_REFUSED {
        warn!("refusing DAVE protocol downgrade to version 0 at {at}, disconnecting");
    } else {
        warn!("invalid DAVE message: {at}, disconnecting");
    }
    if let Some(mut sock) = ws.take() {
        let frame = tokio_tungstenite::tungstenite::protocol::CloseFrame {
            code: CloseCode::from(code),
            reason: "".into(),
        };
        let _ = timeout(Duration::from_secs(1), sock.close(Some(frame))).await;
    }
    DisconnectReason::Closed(code)
}

/// NO_ROUTE (`ConnectionStateChange` of module 921747): the state, op 32 on the first attempt of a reconnect cycle
/// (`0 === this._backoff.fails && this._handleNoRoute()`), and the end of this connection, which the app's backoff
/// reconnects (`_scheduleReconnect`).
pub(crate) async fn no_route(
    ws: &mut Option<Socket>,
    events: &mpsc::UnboundedSender<Event>,
    report: bool,
    at: &str,
) -> &'static str {
    warn!("voice media found no route ({at})");
    emit(events, Event::State(RtcState::NoRoute));
    if report && let Some(sock) = ws.as_mut() {
        let _ = text(sock, signal::no_route()).await;
    }
    "Discord voice found no route to the server; reconnecting"
}

pub(crate) struct OpenedSocket {
    pub ws: Socket,
    pub host: String,
    pub port: u16,
    pub tls_version: Option<&'static str>,
    pub opened_at: Instant,
}

fn ws_target(url: &str) -> Result<(String, u16), &'static str> {
    let parsed = url::Url::parse(url).map_err(|_| "Invalid Discord voice endpoint")?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Invalid Discord voice endpoint");
    }
    match parsed.scheme() {
        "wss" => {
            let host = parsed.host_str().ok_or("Missing Discord voice host")?;
            let raw = match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_string(),
            };
            signal::validate_endpoint_host(&raw)
        }
        #[cfg(feature = "sim")]
        "ws" if crate::sim::active() && parsed.host_str() == Some("127.0.0.1") => {
            let port = parsed
                .port()
                .filter(|p| *p != 0)
                .ok_or("Invalid Discord voice endpoint")?;
            Ok(("127.0.0.1".to_string(), port))
        }
        _ => Err("Invalid Discord voice endpoint"),
    }
}

pub(crate) fn sanitized_ws_error(err: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error;
    match err {
        Error::Io(io_err) => format!("io:{:?}", io_err.kind()),
        Error::Tls(_) => "tls".to_string(),
        Error::Http(resp) => format!("http:{}", resp.status().as_u16()),
        Error::HttpFormat(_) => "http_format".to_string(),
        Error::Protocol(_) => "protocol".to_string(),
        Error::Url(_) => "url".to_string(),
        Error::Capacity(_) => "capacity".to_string(),
        Error::WriteBufferFull(_) => "write_buffer_full".to_string(),
        Error::Utf8(_) => "utf8".to_string(),
        Error::AttackAttempt => "attack_attempt".to_string(),
        Error::ConnectionClosed | Error::AlreadyClosed => "closed".to_string(),
    }
}

/// The system language the socket's `Accept-Language` carries, read once.
fn system_locale() -> &'static str {
    static LOCALE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    LOCALE.get_or_init(|| dc_proto::identity::System::detect().locale)
}

/// The kind of failure of an opening socket, without its address.
fn sanitized_socket_error(err: &dc_http::chromium::SocketError) -> String {
    if err.is_timeout() {
        "timed_out".to_string()
    } else if err.is_dns() {
        "dns".to_string()
    } else if err.is_tls() {
        "tls".to_string()
    } else if err.is_connect() {
        "connect".to_string()
    } else if let Some(status) = err.status() {
        format!("http:{}", status.as_u16())
    } else if err.is_upgrade() || err.is_websocket() {
        "upgrade".to_string()
    } else {
        "other".to_string()
    }
}

pub(crate) fn log_ws_stage_ok(
    kind: &'static str,
    stage: &'static str,
    host: &str,
    port: u16,
    elapsed_ms: u64,
    tls_version: Option<&'static str>,
) {
    debug!(
        kind,
        stage, host, port, elapsed_ms, tls_version, "voice transport stage completed"
    );
}

pub(crate) fn log_ws_stage_err(
    kind: &'static str,
    stage: &'static str,
    host: &str,
    port: u16,
    elapsed_ms: u64,
    error_kind: &str,
) {
    debug!(
        kind,
        stage, host, port, elapsed_ms, error_kind, "voice transport stage failed"
    );
}

pub(crate) fn log_ws_close(
    kind: &'static str,
    host: &str,
    port: u16,
    elapsed_ms: u64,
    close_code: u16,
    reason_len: usize,
) {
    debug!(
        kind,
        stage = "ws_close",
        host,
        port,
        elapsed_ms,
        close_code,
        reason_len,
        "voice websocket closed"
    );
}

pub(crate) async fn open_with_stages(
    kind: &'static str,
    url: &str,
) -> Result<OpenedSocket, &'static str> {
    let (host, port) = ws_target(url)?;
    let opened_at = Instant::now();

    let dns_start = Instant::now();
    let addrs: Vec<SocketAddr> = match timeout(
        Duration::from_secs(10),
        tokio::net::lookup_host((host.as_str(), port)),
    )
    .await
    {
        Ok(Ok(iter)) => {
            let list: Vec<_> = iter.collect();
            let elapsed_ms = dns_start.elapsed().as_millis() as u64;
            if list.is_empty() {
                log_ws_stage_err(kind, "dns", &host, port, elapsed_ms, "empty");
                return Err("Voice DNS resolution failed");
            }
            log_ws_stage_ok(kind, "dns", &host, port, elapsed_ms, None);
            list
        }
        Ok(Err(err)) => {
            log_ws_stage_err(
                kind,
                "dns",
                &host,
                port,
                dns_start.elapsed().as_millis() as u64,
                &format!("io:{:?}", err.kind()),
            );
            return Err("Voice DNS resolution failed");
        }
        Err(_) => {
            log_ws_stage_err(
                kind,
                "dns",
                &host,
                port,
                dns_start.elapsed().as_millis() as u64,
                "timed_out",
            );
            return Err("Voice connection timed out");
        }
    };

    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_SIGNAL))
        .max_frame_size(Some(MAX_SIGNAL))
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_SIGNAL * 2);

    // TCP, TLS and the upgrade in one stage: the page's socket with Chromium's handshake (`dc_http::chromium`), to
    // the addresses looked up above. The negotiated TLS version is not exposed by that connection.
    let tls_start = Instant::now();
    let ws = match timeout(
        Duration::from_secs(22),
        dc_http::chromium::websocket_to(
            url,
            (&host, &addrs),
            dc_proto::pin::WEBAPP_ORIGIN,
            system_locale(),
            config,
        ),
    )
    .await
    {
        Ok(Ok(ws)) => ws,
        Ok(Err(err)) => {
            log_ws_stage_err(
                kind,
                "tls_ws",
                &host,
                port,
                tls_start.elapsed().as_millis() as u64,
                &sanitized_socket_error(&err),
            );
            return Err("Voice TLS connection failed");
        }
        Err(_) => {
            log_ws_stage_err(
                kind,
                "tls_ws",
                &host,
                port,
                tls_start.elapsed().as_millis() as u64,
                "timed_out",
            );
            return Err("Voice connection timed out");
        }
    };
    let tls_version = None;
    log_ws_stage_ok(
        kind,
        "tls_ws",
        &host,
        port,
        tls_start.elapsed().as_millis() as u64,
        tls_version,
    );
    Ok(OpenedSocket {
        ws,
        host,
        port,
        tls_version,
        opened_at,
    })
}

/// Media datagrams are lossy by design: a full buffer or a stray ICMP unreachable drops
/// one packet. Never wait for socket capacity, that would stall audio and signaling.
#[derive(Default)]
pub(crate) struct UdpFailures {
    since: Option<Instant>,
    consecutive: u32,
    pub sent_packets: u64,
    pub sent_bytes: u64,
    /// Datagrams the socket refused, and the last reason, for the debug log.
    pub failed_packets: u64,
    pub last_error: Option<std::io::ErrorKind>,
}
impl UdpFailures {
    /// Best-effort datagram send (RTCP feedback, keepalives, discovery retransmits): never kills
    /// the call on transient routing/interface errors.
    pub(crate) fn send_best_effort(&mut self, socket: &UdpSocket, data: &[u8]) -> bool {
        match socket.try_send(data) {
            Ok(_) => {
                self.since = None;
                self.consecutive = 0;
                self.sent_packets += 1;
                self.sent_bytes += data.len() as u64;
                true
            }
            Err(error) => {
                self.failed_packets += 1;
                self.last_error = Some(error.kind());
                false
            }
        }
    }

    pub(crate) fn send(
        &mut self,
        socket: &UdpSocket,
        data: &[u8],
        outage: &'static str,
    ) -> Result<(), &'static str> {
        if self.send_best_effort(socket, data) {
            return Ok(());
        }
        let now = Instant::now();
        self.consecutive = self.consecutive.saturating_add(1);
        let started = *self.since.get_or_insert(now);
        if self.consecutive >= UDP_MIN_FAILURES && now.duration_since(started) >= UDP_OUTAGE {
            return Err(outage);
        }
        Ok(())
    }

    pub(crate) fn reset(&mut self) {
        self.since = None;
        self.consecutive = 0;
    }
}

/// Receive errors that describe one lost or rejected datagram or transient network blip rather than a dead socket.
pub(crate) fn transient_receive(error: &std::io::Error) -> bool {
    // Windows socket codes that fire during brief Wi-Fi/router/VPN blips or oversized datagrams.
    const WSAEMSGSIZE: i32 = 10040;
    const WSAENETDOWN: i32 = 10050;
    const WSAENETUNREACH: i32 = 10051;
    const WSAECONNABORTED: i32 = 10053;
    const WSAEHOSTUNREACH: i32 = 10065;
    matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::Interrupted
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::NetworkUnreachable
            | std::io::ErrorKind::HostUnreachable
            | std::io::ErrorKind::NetworkDown
    ) || (cfg!(windows)
        && matches!(
            error.raw_os_error(),
            Some(WSAEMSGSIZE | WSAENETDOWN | WSAENETUNREACH | WSAECONNABORTED | WSAEHOSTUNREACH)
        ))
}

/// Outcome of applying a call `Op 21` (`DavePrepareTransition`) or `Op 22` (`DaveExecuteTransition`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CallTransitionEffect {
    send_ready: bool,
    force_keyframe: bool,
    send_pli: bool,
    reset_invalid: bool,
}

/// One-shot Stage v0 -> v1 encryption switch for a call connection.
/// Fires at most once, only when `dave.protocol()` transitions from 0 to 1.
/// Ordinary encrypted calls (protocol 1 from the start) never trip it.
#[derive(Default)]
struct CallStageSwitch {
    was_unencrypted: bool,
}

struct CallSwitchMedia<'a> {
    video_sender: &'a mut Option<VideoSender>,
    camera_frames: &'a mut mpsc::Receiver<EncodedFrame>,
    camera_sent_keyframe: &'a mut bool,
    capture: &'a std_mpsc::Receiver<Captured>,
    playout: &'a CallPlayout,
    session_gen: u64,
    remote_speaking: &'a mut activity::RemoteSpeaking,
    receivers: &'a mut Receivers,
    decoders: &'a mut Decoders,
    secure: &'a mut bool,
    was_secure: &'a mut bool,
    transport_ready: bool,
}

impl CallStageSwitch {
    fn note_unencrypted(&mut self, dave: &Dave) {
        if dave.unencrypted() {
            self.was_unencrypted = true;
        }
    }

    /// Runs the full encryption switch once when `dave` moves from version 0 to version 1.
    /// Returns `true` if the switch ran; ordinary v1 connections always return `false`.
    fn finish(&mut self, dave: &Dave, media: &mut CallSwitchMedia<'_>) -> bool {
        if dave.unencrypted() {
            self.was_unencrypted = true;
            return false;
        }
        if !self.was_unencrypted {
            return false;
        }
        self.was_unencrypted = false;
        if let Some(sender) = media.video_sender.as_mut() {
            sender.clear();
        }
        while media.camera_frames.try_recv().is_ok() {}
        *media.camera_sent_keyframe = false;
        while media.capture.try_recv().is_ok() {}
        let _ = media.playout.clear_for_switch(media.session_gen);
        media.remote_speaking.clear();
        media.decoders.clear();
        media.receivers.reset_buffers();
        *media.secure = dave.media_secure() && media.transport_ready;
        if !*media.secure {
            *media.was_secure = false;
        }
        true
    }
}

struct CallTransitionState<'a> {
    resuming: bool,
    ready_announced: &'a mut bool,
    deadline: &'a mut Option<Instant>,
    now: Instant,
}

fn apply_call_prepare_transition(
    stage_switch: &mut CallStageSwitch,
    dave: &mut Dave,
    id: u16,
    state: CallTransitionState<'_>,
    media: &mut CallSwitchMedia<'_>,
) -> Result<CallTransitionEffect, &'static str> {
    let mut effect = CallTransitionEffect::default();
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
            if dave.waiting {
                *state.ready_announced = false;
            }
        }
        PrepareOutcome::PendingGroup => {
            state
                .deadline
                .get_or_insert_with(|| state.now + RENEGOTIATION);
        }
    }
    if stage_switch.finish(dave, media) && *media.secure {
        effect.force_keyframe = true;
        effect.send_pli = true;
    }
    Ok(effect)
}

fn apply_call_execute_transition(
    stage_switch: &mut CallStageSwitch,
    dave: &mut Dave,
    id: u16,
    state: CallTransitionState<'_>,
    media: &mut CallSwitchMedia<'_>,
) -> Result<CallTransitionEffect, &'static str> {
    let mut effect = CallTransitionEffect::default();
    match dave.execute(id) {
        Ok(true) => {
            if dave.settled() && !state.resuming {
                *state.deadline = None;
            } else if !dave.settled() && !dave.waiting {
                state
                    .deadline
                    .get_or_insert_with(|| state.now + RENEGOTIATION);
            }
            if stage_switch.finish(dave, media) && *media.secure {
                effect.force_keyframe = true;
                effect.send_pli = true;
            }
        }
        Ok(false) => {}
        Err(_) => {
            *state.ready_announced = false;
            let _ = media.playout.clear_for(media.session_gen);
            media.remote_speaking.clear();
            dave.reset()?;
            *state.deadline = Some(state.now + RENEGOTIATION);
            effect.reset_invalid = true;
            let _ = stage_switch.finish(dave, media);
        }
    }
    Ok(effect)
}

fn apply_call_prepare_epoch(
    stage_switch: &mut CallStageSwitch,
    dave: &mut Dave,
    deadline: &mut Option<Instant>,
    now: Instant,
    media: &mut CallSwitchMedia<'_>,
) -> Result<bool, &'static str> {
    dave.reinitialize()?;
    if dave.alone() {
        dave.require_encrypted();
    }
    *deadline = Some(now + RENEGOTIATION);
    Ok(stage_switch.finish(dave, media))
}

/// Updates the privacy-code announcement edge and clears `deadline` whenever DAVE has settled or
/// entered sole-member waiting and no Resume is under way. Keeping this gated on `dave.settled()`
/// rather than `dave.media_ready()` keeps `deadline` armed during a Stage v0 -> v1 upgrade, after
/// an ignored commit with no Welcome, or while a prepared transition awaits execution.
fn update_negotiation_state(
    dave: &Dave,
    transport_ready: bool,
    resuming: bool,
    ready_announced: &mut bool,
    deadline: &mut Option<Instant>,
) -> bool {
    let settled = dave.settled() && transport_ready;
    let waiting = dave.waiting && transport_ready;
    if (settled || waiting) && !resuming {
        *deadline = None;
    }
    if !settled {
        *ready_announced = false;
    } else if !*ready_announced {
        *ready_announced = true;
        return true;
    }
    false
}

fn negotiation_timeout(
    hello: bool,
    transport: bool,
    key: bool,
    dave: &Dave,
    resuming: bool,
) -> &'static str {
    if resuming {
        "Discord voice resume acknowledgement timed out; rejoin the call"
    } else if !hello {
        "Discord voice Hello timed out; rejoin the call"
    } else if !transport {
        "Discord voice Ready timed out; rejoin the call"
    } else if !key {
        "Discord voice protocol selection timed out; no transport key was received"
    } else if dave.session.is_ready() && dave.transitioning() {
        "Discord DAVE transition execution timed out; no audio was enabled"
    } else {
        "Discord DAVE group negotiation timed out; no accepted commit or welcome was received"
    }
}

/// The official client's default: a voice channel's 64 kb/s, variable, speech-tuned, with in-band FEC. Serein's profile
/// (dual-mono stereo at 510 kb/s CBR) sent packets the other members never played: the voice server forwards a
/// channel's bitrate, not five times it. Mono capture is still sent as dual-mono stereo, as the SDP asks.
/// `packetLossRate` of `getConnectionTransportOptions` (module 31595), as a percentage.
const EXPECTED_LOSS_PERCENT: i32 = 30;

fn encoder() -> Result<Encoder, &'static str> {
    let fail = |_| "Opus encoder configuration failed";
    let mut encoder = Encoder::new(48_000, Channels::Stereo, Application::Voip).map_err(fail)?;
    encoder.set_bitrate(Bitrate::Bits(64_000)).map_err(fail)?;
    encoder.set_vbr(true).map_err(fail)?;
    encoder.set_complexity(10).map_err(fail)?;
    encoder.set_signal(opus2::Signal::Voice).map_err(fail)?;
    encoder.set_inband_fec(true).map_err(fail)?;
    // `packetLossRate: .3` of the transport options (module 31595): the encoder plans its in-band FEC for 30 % loss.
    encoder
        .set_packet_loss_perc(EXPECTED_LOSS_PERCENT)
        .map_err(fail)?;
    encoder.set_dtx(false).map_err(fail)?;
    Ok(encoder)
}

/// While a call is up, global attenuation may hold other applications down; this is its end. Dropping it (the call
/// ended, an error, an abort) puts them back.
struct Presence;

impl Presence {
    fn begin() -> Self {
        dc_winaudio::attenuation().set_in_call(true);
        Self
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        dc_winaudio::attenuation().set_in_call(false);
    }
}

pub(crate) fn emit(events: &mpsc::UnboundedSender<Event>, event: Event) {
    // A dropped receiver is the app not listening; the call itself is ended through Controls.
    let _ = events.send(event);
}

/// Rate limit for anonymous `info!` audio receive drop diagnostics.
const RECEIVE_DROP_LOG_INTERVAL: Duration = Duration::from_secs(10);
/// Upper bound on distinct unknown SSRCs tracked per call for diagnostics.
const MAX_TRACKED_UNKNOWN_SSRCS: usize = 256;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ReceiveDropCounts {
    unknown_ssrc: u64,
    unknown_ssrc_distinct: usize,
    not_dave_member: u64,
    decrypt_no_decryptor: u64,
    decrypt_unencrypted: u64,
    decrypt_no_cryptor: u64,
}

impl ReceiveDropCounts {
    fn total(self) -> u64 {
        self.unknown_ssrc
            + self.not_dave_member
            + self.decrypt_no_decryptor
            + self.decrypt_unencrypted
            + self.decrypt_no_cryptor
    }
}

/// Rate-limited, anonymous counters of dropped inbound audio packets for user log files.
struct ReceiveDropDiag {
    counts: ReceiveDropCounts,
    unknown_ssrcs: HashSet<u32>,
    last_logged: Option<ReceiveDropCounts>,
    next_log_at: Instant,
}

impl ReceiveDropDiag {
    fn new(now: Instant) -> Self {
        Self {
            counts: ReceiveDropCounts::default(),
            unknown_ssrcs: HashSet::new(),
            last_logged: None,
            next_log_at: now + RECEIVE_DROP_LOG_INTERVAL,
        }
    }

    fn record_unknown_ssrc(&mut self, ssrc: u32) {
        self.counts.unknown_ssrc = self.counts.unknown_ssrc.saturating_add(1);
        if self.unknown_ssrcs.len() < MAX_TRACKED_UNKNOWN_SSRCS {
            self.unknown_ssrcs.insert(ssrc);
            self.counts.unknown_ssrc_distinct = self.unknown_ssrcs.len();
        }
    }

    fn record_not_dave_member(&mut self) {
        self.counts.not_dave_member = self.counts.not_dave_member.saturating_add(1);
    }

    fn record_decrypt_failure(&mut self, reason: DecryptFailure) {
        match reason {
            DecryptFailure::NoDecryptor => {
                self.counts.decrypt_no_decryptor = self.counts.decrypt_no_decryptor.saturating_add(1);
            }
            DecryptFailure::UnencryptedFrame => {
                self.counts.decrypt_unencrypted = self.counts.decrypt_unencrypted.saturating_add(1);
            }
            DecryptFailure::NoValidCryptor => {
                self.counts.decrypt_no_cryptor = self.counts.decrypt_no_cryptor.saturating_add(1);
            }
        }
    }

    /// Emits at most one `info!` line per 10 s, only when something was dropped and the counts changed.
    /// Logs counts only: never a user id, SSRC, key, name, or token.
    fn maybe_log(
        &mut self,
        now: Instant,
        call_users: usize,
        known_ssrcs: usize,
        decryptors: usize,
    ) -> bool {
        if now < self.next_log_at
            || self.counts.total() == 0
            || self.last_logged == Some(self.counts)
        {
            return false;
        }
        self.last_logged = Some(self.counts);
        self.next_log_at = now + RECEIVE_DROP_LOG_INTERVAL;
        info!(
            unknown_ssrc = self.counts.unknown_ssrc,
            unknown_ssrc_distinct = self.counts.unknown_ssrc_distinct,
            not_dave_member = self.counts.not_dave_member,
            decrypt_no_decryptor = self.counts.decrypt_no_decryptor,
            decrypt_unencrypted = self.counts.decrypt_unencrypted,
            decrypt_no_cryptor = self.counts.decrypt_no_cryptor,
            call_users,
            known_ssrcs,
            decryptors,
            "voice audio receive drops"
        );
        true
    }
}

/// How long someone's audio may fail decryption after a resume: past `RATCHET_EXPIRY` of `davey` (10 s) no frame can
/// still belong to keys that were replaced.
const RESUMED_UNDECRYPTABLE: Duration = Duration::from_secs(10);

/// After an in-place resume, since when each participant's audio has failed decryption with none decrypted in
/// between. A group change that was missed during the outage and not sent again leaves both sides with keys the other
/// does not have, and nothing later repairs it while the group stays as it is. The official client has no such check.
#[derive(Default)]
struct ResumedAudio {
    resumed: bool,
    failing: HashMap<u64, Instant>,
}

impl ResumedAudio {
    fn decrypted(&mut self, user: u64) {
        self.failing.remove(&user);
    }

    /// True once the audio of `user` failed for [`RESUMED_UNDECRYPTABLE`].
    fn failed(&mut self, user: u64, now: Instant) -> bool {
        self.resumed
            && now.saturating_duration_since(*self.failing.entry(user).or_insert(now))
                >= RESUMED_UNDECRYPTABLE
    }
}

pub(crate) struct SessionGuard {
    playout: Arc<CallPlayout>,
    rtc_stats: Arc<RtcStatsStore>,
    generation: u64,
}

impl SessionGuard {
    pub(crate) fn enter(playout: Arc<CallPlayout>, rtc_stats: Arc<RtcStatsStore>) -> Self {
        let generation = playout.begin_session();
        Self {
            playout,
            rtc_stats,
            generation,
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if self.playout.end_session(self.generation) {
            self.rtc_stats
                .update(|snap| *snap = RtcStatsSnapshot::default());
        }
    }
}

pub(crate) async fn run(
    credentials: Credentials,
    mut controls: watch::Receiver<ControlState>,
    events: mpsc::UnboundedSender<Event>,
    shared: Arc<Shared>,
    guard: SessionGuard,
) -> Result<DisconnectReason, &'static str> {
    #[cfg(feature = "sim")]
    let _live = crate::sim::Live::call();
    let session_gen = guard.generation();
    let _guard = guard;
    let url = signal::endpoint_url(&credentials.endpoint)?;
    if controls.borrow_and_update().disconnect {
        return Ok(DisconnectReason::Requested);
    }
    let mut system_seen = controls.borrow().system_seq;
    emit(&events, Event::State(RtcState::Connecting));
    let playout = Arc::clone(&shared.playout);
    playout.sync_user_mix_table(&shared.user_mix.lock().unwrap_or_else(|e| e.into_inner()));
    let own = credentials.user_id;
    let opened = open_with_stages("call", &url).await?;
    let mut ws: Option<Socket> = Some(opened.ws);
    let mut diag_host = opened.host;
    let mut diag_port = opened.port;
    let mut tls_version = opened.tls_version;
    let mut connect_started = opened.opened_at;
    // Only voice-scoped credentials go to this validated endpoint.
    text(
        ws.as_mut().expect("fresh voice socket"),
        signal::identify(&credentials.ids(), Context::Call),
    )
    .await?;
    emit(&events, Event::State(RtcState::Authenticating));

    let mut dave = Dave::new(own, credentials.channel_id)?.with_stage(credentials.stage);
    let mut mode: Option<Mode> = None;
    let mut transport: Option<Transport> = None;
    let mut secured_at: Option<Instant> = None;
    // Where packets go, for the debug log every five seconds: received, opened by the transport, from a known user,
    // decrypted by DAVE; and sent.
    let mut tally = [0u32; 5];
    // Per voice stream, the last packet's sequence and arrival; and, over the log's interval, the longest wait between
    // two consecutive packets (20 ms when on time). Long waits followed by bursts are what makes the jitter buffer raise
    // its delay; a local stall shows here as well as a network one.
    let mut last_audio: HashMap<u32, (u16, Instant)> = HashMap::new();
    let mut arrival_gap_max = Duration::ZERO;
    let mut tally_at = Instant::now() + Duration::from_secs(5);
    let mut receive_drops = ReceiveDropDiag::new(Instant::now());
    let mut resumed_audio = ResumedAudio::default();
    let mut udp: Option<UdpSocket> = None;
    let mut udp_peer: Option<SocketAddr> = None;
    // Declared after `udp`, so the flow is taken out of qWAVE before the socket closes.
    let mut qos_flow: Option<dc_winaudio::QosFlow> = None;
    let mut qos_wanted: Option<bool> = None;
    let mut presence: Option<Presence> = None;
    let mut attenuating = (false, false);
    let mut input_reported: Option<bool> = None;
    let mut next_udp_ping = Instant::now();
    let mut udp_ping = crate::udp_ping::UdpPing::default();
    let mut udp_failures = UdpFailures::default();
    let mut discovering = false;
    let mut discovery_started = Instant::now();
    let mut discovery_retry_at = Instant::now();
    let mut discovery_deadline = Instant::now();
    let mut routing_time_ms: Option<u64> = None;
    let mut ssrc = 0u32;
    let mut media_session_id: Option<String> = None;
    let mut ping_ms: Option<u64> = None;
    let mut loss_tracker = crate::outbound_loss::OutboundLossTracker::default();
    let mut inbound_loss_at = Instant::now() + Duration::from_secs(1);
    let mut inbound_loss = None;
    let mut last_audio_timestamp = 0u32;
    let mut last_sr_audio_packets = 0u64;
    let mut last_sr_video_packets = 0u64;
    let mut next_sr_at = Instant::now() + Duration::from_secs(2);
    let mut inbound_packets = 0u64;
    let mut inbound_bytes = 0u64;
    let mut inbound_audio_packets: HashMap<u32, u64> = HashMap::new();
    let mut inbound_audio_bytes: HashMap<u32, u64> = HashMap::new();
    let mut decryption_failures = 0u64;
    let mut outbound_audio_packets = 0u64;
    let mut outbound_audio_bytes = 0u64;
    let mut outbound_audio_frames = 0u64;
    let mut local_audio_encrypt_ok = 0u64;
    let mut seq_ack: i64 = -1;
    let mut server_version = 0u64;
    let mut heartbeat_ms: Option<u64> = None;
    let mut heartbeat_at = Instant::now();
    let mut hello_deadline = Instant::now() + HELLO_TIMEOUT;
    let mut awaiting_ack = None;
    let mut heartbeat_nonce = 0u64;
    let mut heartbeat_sent = Instant::now();
    // `expeditedHeartbeatTimeout`: the deadline of a heartbeat sent at once for a system event.
    let mut expedited: Option<Instant> = None;
    let mut last_inbound_at = Instant::now();
    // Set when the socket died or went silent; schedules a non-blocking in-place resume (`921747.js`).
    let mut reconnect: Option<&'static str> = None;
    let mut ws_resume_task: Option<tokio::task::JoinHandle<Result<OpenedSocket, &'static str>>> =
        None;
    let mut ws_resume_at: Option<Instant> = None;
    let mut last_healthy_at = Instant::now();
    let mut deadline = Some(Instant::now() + NEGOTIATION);
    let mut ready_announced = false;
    let mut connected = false;
    let mut resuming = false;
    let mut resume_attempts = 0u8;

    let mut encoder = encoder()?;
    let mut sequence: u16 = rand::random();
    // The RTP timestamp runs on the microphone's frames (`capture.rs`).
    let mut send_pacer = SendPacer::new(rand::random());
    let mut send_steps: Vec<Step> = Vec::with_capacity(32);
    let mut sent_voice: Vec<Frame> = Vec::with_capacity(16);
    let mut packet = [0u8; MAX_PACKET + 1];
    let mut encoded = [0u8; 1275];
    let mut stereo = [0.0f32; 1920];
    let mut soft_clip = SoftClip::new(Channels::Stereo);
    let mut ticks = clock::ticks()?;
    // The pacer wakes on a high-resolution clock: tokio's timer would round each wait up to the system tick.
    let (pacer_clock, mut pacer_wakes) = clock::PacerClock::start()?;
    // The camera's encoded pictures that found the channel full: the chain needs a keyframe.
    let camera_overflow = Arc::new(AtomicBool::new(false));
    let camera_dims = Arc::new((AtomicU32::new(0), AtomicU32::new(0)));
    let camera_frames_captured = Arc::new(AtomicU64::new(0));
    let mut signal_window = Instant::now();
    let mut signal_count = 0u16;

    // Devices open only once the call is secured (or waiting alone), never before.
    // 320 ms of frames: a loop busy with a burst of traffic sends what queued once it is free.
    let (capture_send, capture) = std_mpsc::sync_channel::<Captured>(16);
    let mut capture_sender_end = Some(capture_send);
    let mut audio: Option<Audio> = None;
    let mut was_playout_active = false;
    let mut local_activity = 0u8;
    let mut remote_speaking = activity::RemoteSpeaking::default();
    let mut speakers_at = Instant::now();
    let mut speaking_buf: Vec<u64> = Vec::with_capacity(crate::dave::MAX_PARTICIPANTS);
    struct ClearClipsSpeakingOnDrop;
    impl Drop for ClearClipsSpeakingOnDrop {
        fn drop(&mut self) {
            dc_clips::recorder().clear_speaking();
        }
    }
    let _clear_clips_speaking = ClearClipsSpeakingOnDrop;
    let mut last_speakers = BTreeSet::new();
    let mut consented_clips = BTreeSet::new();
    let mut clients = BTreeSet::new();
    let mut stats_at = Instant::now() + Duration::from_millis(250);
    let mut fps_at = Instant::now() + Duration::from_secs(1);
    let mut last_fps_at = Instant::now();
    let mut prev_camera_frames = 0u64;
    let mut camera_fps = 0u32;
    let mut prev_encoded_frames = 0u64;
    let mut encoded_fps = 0u32;
    let mut prev_decoded_frames: HashMap<u64, u64> = HashMap::new();
    let mut decoded_fps: HashMap<u64, u32> = HashMap::new();

    // Video: what arrives from the others, and our camera.
    let hub = shared.hub.clone();
    let mut codecs = CodecTable::build(
        dc_media::video_capabilities(),
        signal::disabled_encode_codecs(),
        false,
    );
    let mut receivers = Receivers::with_codecs(codecs.clone());
    let mut decoders = Decoders::new(hub.clone(), |_| VideoSource::Camera);
    let mut sent_wants = None;
    let mut cameras_visible = false;
    let mut sources_changed = false;
    let mut wants_video_at = Instant::now();
    let mut camera_limit = CAMERA_MAX_BITRATE;
    let mut remote_wants = RemoteWantsTracker::default();
    let mut offscreen = crate::video::camera_wants::Offscreen::new(credentials.stage);
    // A camera that is on stays on over a new connection: module 754712 applies its video state again at
    // `RTC_CONNECTED`, and module 31595 calls `setVideoBroadcast(shouldConnectionBroadcastVideo)` on `Connected`.
    let mut video_request_seen = controls.borrow().video_request;
    let mut camera_wish: Option<String> = shared
        .camera
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut camera: Option<Camera> = None;
    let mut camera_task: Option<tokio::task::JoinHandle<Result<Camera, String>>> = None;
    let (camera_send, mut camera_frames) = mpsc::channel::<EncodedFrame>(4);
    let mut video_sender: Option<VideoSender> = None;
    let mut video_ssrc = 0u32;
    let mut rtx_ssrc = 0u32;
    let mut video_announced = false;
    let mut secure = false;
    let mut was_secure = false;
    let mut stage_switch = CallStageSwitch::default();
    let mut camera_sent_keyframe = false;
    // The server's keyframe interval (op 4 or 14), for the camera sender.
    let mut keyframe_interval = 0u64;
    let mut video_tally = [0u32; 3];
    let mut last_received = receive::ReceiveTally::default();
    let mut last_tally_at = Instant::now();

    loop {
        if let Some(reason) = reconnect.take() {
            ws = None;
            if let Some(task) = ws_resume_task.take() {
                task.abort();
            }
            // `handleClose`: past `backoff.fails > 3` the socket gives up; the resume window is checked once the new
            // socket opens (`doResumeOrClose`).
            if transport.is_none() || resume_attempts >= MAX_RESUMES {
                return Err(reason);
            }
            let delay = ws_resume_backoff(resume_attempts);
            resume_attempts += 1;
            debug!(
                attempt = resume_attempts,
                delay_ms = delay.as_millis() as u64,
                "voice socket lost; scheduling in-place resume while keeping media alive"
            );
            resuming = true;
            ws_resume_at = Some(Instant::now() + delay);
            deadline = Some(Instant::now() + RENEGOTIATION + delay);
            heartbeat_ms = None;
            awaiting_ack = None;
            expedited = None;
        }
        pacer_clock.set(
            video_sender
                .as_ref()
                .and_then(VideoSender::deadline)
                .map(Instant::into_std),
        );
        tokio::select! {
            changed = controls.changed() => {
                if changed.is_err() || controls.borrow().disconnect {
                    if let Some(task) = ws_resume_task.take() {
                        task.abort();
                    }
                    log_ws_close("call", &diag_host, diag_port, connect_started.elapsed().as_millis() as u64, 1000, 0);
                    // The connection that replaces this one opens the camera again: it is free before the close is
                    // waited for.
                    drop(camera_task.take());
                    drop(camera.take());
                    if let Some(sock) = ws.as_mut() {
                        let _ = timeout(Duration::from_secs(1), sock.close(None)).await;
                    }
                    return Ok(DisconnectReason::Requested);
                }
                let request = controls.borrow().video_request;
                if request != video_request_seen {
                    video_request_seen = request;
                    camera_wish = shared.camera.lock().unwrap_or_else(|e| e.into_inner()).clone();
                }
                let (seq, system) = {
                    let control = controls.borrow();
                    (control.system_seq, control.system)
                };
                if seq != system_seen && let Some(system) = system {
                    system_seen = seq;
                    let now = Instant::now();
                    match system.expedite() {
                        Some((ms, _)) if ws.is_some() && heartbeat_ms.is_some() => {
                            debug!(?system, "performing an expedited voice heartbeat");
                            heartbeat_nonce = heartbeat_nonce.wrapping_add(1);
                            heartbeat_sent = now;
                            text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::heartbeat(heartbeat_nonce, seq_ack, server_version)).await?;
                            awaiting_ack = Some(heartbeat_nonce);
                            expedited = Some(now + Duration::from_millis(u64::from(ms)));
                        }
                        // `resetBackoff`: with the socket gone after a failure, retry at once.
                        Some((_, true)) | None => {
                            if ws.is_none() && resume_attempts > 0 && ws_resume_task.is_none() {
                                debug!(?system, "voice connection backoff reset");
                                resume_attempts = 0;
                                ws_resume_at = Some(now);
                            }
                        }
                        Some((_, false)) => {}
                    }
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
                        // `doResumeOrClose`: a session silent for longer than the window is not resumed (4801).
                        if last_healthy_at.elapsed() > RESUME_WINDOW {
                            let mut gone = Some(reopened.ws);
                            return Ok(refuse(&mut gone, close::UNRESUMABLE, "resume window").await);
                        }
                        // `_handleResuming` runs `fastUdpReconnect` on every resume.
                        if let Some(peer) = udp_peer
                            && let Some(fresh_udp) = rebind_udp(peer).await
                        {
                            debug!("voice fast UDP reconnect refreshed local socket");
                            qos_flow = None;
                            qos_wanted = None;
                            udp = Some(fresh_udp);
                            udp_failures.reset();
                        }
                        if text(&mut reopened.ws, signal::resume(&credentials.ids(), seq_ack)).await.is_ok() {
                            // `doResume` renews `lastHeartbeatAckTime`: each attempt gets the whole window.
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
                            reconnect = Some("Voice resume failed; rejoin the call");
                        }
                    }
                    _ => {
                        reconnect = Some("Voice resume failed; rejoin the call");
                    }
                }
            },
            wake = pacer_wakes.recv() => {
                if wake.is_none() {
                    return Err("Pacer clock stopped");
                }
                if let (Some(sender), Some(crypto), Some(socket)) = (video_sender.as_mut(), transport.as_mut(), udp.as_ref()) {
                    let _ = sender.flush(Instant::now(), crypto, |data| {
                        udp_failures.send_best_effort(socket, data);
                        Ok::<(), &'static str>(())
                    });
                }
            },
            frame = camera_frames.recv(), if video_sender.as_ref().is_some_and(|sender| sender.accepts(Instant::now())) => {
                let Some(frame) = frame else { continue };
                if !secure || (!camera_sent_keyframe && !frame.keyframe) {
                    // Nothing can leave yet: ask for a keyframe to start from once it can.
                    camera_sent_keyframe = false;
                    if let Some(camera) = &camera {
                        camera.force_keyframe();
                    }
                    continue;
                }
                if let Some(sender) = video_sender.as_mut() {
                    match sender.offer(&frame, &mut dave, Instant::now()) {
                        Ok(true) => camera_sent_keyframe |= frame.keyframe,
                        Ok(false) => {
                            // The pacer's memory bound refused it: the chain is broken until a keyframe.
                            debug!("camera picture refused by the pacer; asking for a keyframe");
                            camera_sent_keyframe = false;
                            if let Some(camera) = &camera {
                                camera.force_keyframe();
                            }
                        }
                        Err(error) => {
                            // A bad picture costs that picture, never the call.
                            debug!(error, "camera picture dropped");
                            camera_sent_keyframe = false;
                            if let Some(camera) = &camera {
                                camera.force_keyframe();
                            }
                        }
                    }
                }
            },
            tick = ticks.recv() => {
                if tick.is_none() {
                    return Err("Media clock stopped");
                }
                let now = Instant::now();
                if ws.is_none()
                    && ws_resume_task.is_none()
                    && ws_resume_at.is_some_and(|at| now >= at)
                {
                    ws_resume_at = None;
                    let url_clone = url.clone();
                    ws_resume_task = Some(tokio::spawn(async move {
                        open_with_stages("call", &url_clone).await
                    }));
                }
                if deadline.is_some_and(|d| now >= d) {
                    if resuming && transport.is_some() && resume_attempts < MAX_RESUMES {
                        reconnect = Some("Discord voice resume acknowledgement timed out; rejoin the call");
                        continue;
                    }
                    return Err(negotiation_timeout(heartbeat_ms.is_some(), udp.is_some(), transport.is_some(), &dave, resuming));
                }
                if ws.is_some() && heartbeat_ms.is_none() && now >= hello_deadline {
                    if transport.is_none() {
                        return Err("Discord voice Hello timed out; rejoin the call");
                    }
                    reconnect = Some("Discord voice Hello timed out; rejoin the call");
                    continue;
                }
                if discovering {
                    if now >= discovery_deadline {
                        log_ws_stage_err(
                            "call",
                            "udp_discovery",
                            &diag_host,
                            diag_port,
                            discovery_started.elapsed().as_millis() as u64,
                            "timed_out",
                        );
                        return Err(no_route(&mut ws, &events, credentials.report_no_route, "discovery").await);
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
                if transport.is_some() && !discovering && udp.is_some() && now.duration_since(last_inbound_at) >= UDP_RECONNECT_INTERVAL {
                    last_inbound_at = now;
                    if let Some(peer) = udp_peer
                        && let Some(fresh_udp) = rebind_udp(peer).await
                    {
                        debug!("no voice datagram for the reconnect interval; UDP socket rebound");
                        qos_flow = None;
                        qos_wanted = None;
                        udp = Some(fresh_udp);
                        udp_failures.reset();
                    }
                }
                if ws.is_some() && let Some(interval) = heartbeat_ms {
                    match beat(now, heartbeat_at, awaiting_ack.is_some(), expedited) {
                        Beat::Wait => {}
                        Beat::Skip => heartbeat_at = now + Duration::from_millis(interval),
                        Beat::TimedOut => {
                            expedited = None;
                            reconnect = Some("Discord voice heartbeat was not acknowledged; rejoin the call");
                            continue;
                        }
                        Beat::Send => {
                            heartbeat_nonce = heartbeat_nonce.wrapping_add(1);
                            heartbeat_sent = Instant::now();
                            text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::heartbeat(heartbeat_nonce, seq_ack, server_version)).await?;
                            awaiting_ack = Some(heartbeat_nonce);
                            heartbeat_at = now + Duration::from_millis(interval);
                        }
                    }
                }
                if secured_at.is_some_and(|at| now >= at + PEER_GRACE) && !discovering && !resuming && dave.should_wait_for_peer() {
                    dave.enter_sole_member_waiting()?;
                    let mut media = CallSwitchMedia {
                        video_sender: &mut video_sender,
                        camera_frames: &mut camera_frames,
                        camera_sent_keyframe: &mut camera_sent_keyframe,
                        capture: &capture,
                        playout: &playout,
                        session_gen,
                        remote_speaking: &mut remote_speaking,
                        receivers: &mut receivers,
                        decoders: &mut decoders,
                        secure: &mut secure,
                        was_secure: &mut was_secure,
                        transport_ready: transport.is_some() && !discovering,
                    };
                    let _ = stage_switch.finish(&dave, &mut media);
                }
                // Media (UDP + DAVE) stays live while the control WebSocket resumes in the background (`921747.js`).
                let transport_ready = transport.is_some() && !discovering;
                let enabled = dave.media_ready() && transport_ready;
                let waiting = dave.waiting && transport_ready;
                if update_negotiation_state(
                    &dave,
                    transport_ready,
                    resuming,
                    &mut ready_announced,
                    &mut deadline,
                ) && let Some(code) = dave.session.voice_privacy_code()
                {
                    emit(&events, Event::PrivacyCode(code.to_owned()));
                }
                if (enabled || waiting) && !connected {
                    connected = true;
                    emit(&events, Event::State(RtcState::RtcConnected));
                    emit(&events, Event::Connected);
                    presence = Some(Presence::begin());
                }
                if (enabled || waiting) && audio.is_none() && let Some(capture_send) = capture_sender_end.take() {
                    #[cfg(feature = "sim")]
                    let started = if crate::sim::active() {
                        Audio::start_simulated(capture_send, Arc::clone(&playout), credentials.session_id.to_string())
                    } else {
                        Audio::start(capture_send, Arc::clone(&playout))
                    };
                    #[cfg(not(feature = "sim"))]
                    let started = Audio::start(capture_send, Arc::clone(&playout));
                    audio = Some(started?);
                }
                // Quality of Service follows the setting while the call runs.
                let wanted = prefs().qos();
                if qos_wanted != Some(wanted) && let Some(socket) = &udp {
                    qos_wanted = Some(wanted);
                    match dc_winaudio::qos::plan(wanted, qos_flow.is_some()) {
                        dc_winaudio::Plan::Add => {
                            #[cfg(windows)]
                            {
                                use std::os::windows::io::AsRawSocket;
                                match dc_winaudio::QosFlow::voice(socket.as_raw_socket()) {
                                    Ok(flow) => {
                                        debug!("voice packets marked as high priority");
                                        qos_flow = Some(flow);
                                    }
                                    Err(error) => warn!("voice packet priority not set: {error}"),
                                }
                            }
                            #[cfg(not(windows))]
                            let _ = socket;
                        }
                        dc_winaudio::Plan::Remove => {
                            qos_flow = None;
                            debug!("voice packets back to normal priority");
                        }
                        dc_winaudio::Plan::Keep => {}
                    }
                }
                // Whether the microphone delivers any input, for the "No Audio Detected" warning.
                let detected = prefs().input_detected();
                if detected != input_reported {
                    input_reported = detected;
                    emit(&events, Event::InputDetected { detected });
                }
                let control = *controls.borrow();
                if let Some(audio) = &audio {
                    audio.set_ready(enabled || waiting);
                    audio.set_controls(control.self_mute, control.self_deaf);
                    audio.set_loopback(control.loopback);
                }
                // Every frame the worker captured goes out in order, on the microphone's timeline (`capture.rs`): a
                // late frame is only late, and a tick lost to a busy loop only bunches the frames up.
                let muted = control.self_mute || control.self_deaf;
                send_steps.clear();
                let latest = if waiting {
                    send_pacer.idle(&capture, now.into_std())
                } else {
                    send_pacer.tick(&capture, enabled && !muted, now.into_std(), &mut send_steps)
                };
                local_activity = if (enabled || waiting) && !muted {
                    let bridge_jitter = waiting && !prefs().processing.push_to_talk();
                    activity::local_hold(latest.as_ref(), bridge_jitter, local_activity)
                } else {
                    0
                };
                let active = enabled && !muted && latest.is_some();
                let local_audio_level = if active {
                    latest.as_ref().map_or(0.0, |frame| activity::energy(frame).min(1.0))
                } else {
                    0.0
                };
                sent_voice.clear();
                for step in send_steps.drain(..) {
                    let (data, timestamp) = match step {
                        Step::Speaking(on) => {
                            if !resuming {
                                text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::speaking(on, ssrc)).await?;
                            }
                            continue;
                        }
                        _ if !enabled => continue,
                        Step::Voice { frame, timestamp } => {
                            outbound_audio_frames += 1;
                            sent_voice.push(frame);
                            for (sample, pair) in frame.iter().zip(stereo.as_chunks_mut::<2>().0) {
                                let sample = if sample.is_finite() { sample.clamp(-1.0, 1.0) } else { 0.0 };
                                pair[0] = sample;
                                pair[1] = sample;
                            }
                            soft_clip.apply(&mut stereo);
                            let length = encoder.encode_float(&stereo, &mut encoded).map_err(|_| "Opus encoding failed")?;
                            let encrypted = dave
                                .encrypt(davey::MediaType::AUDIO, davey::Codec::OPUS, &encoded[..length])
                                .map_err(|_| "DAVE audio encryption failed")?
                                .into_owned();
                            local_audio_encrypt_ok += 1;
                            (encrypted, timestamp)
                        }
                        Step::Silence { timestamp } => {
                            // Encode silence so Opus LBRR clears the final syllable of the finished spurt.
                            let silence_pcm = [0.0f32; rtp::FRAME_SAMPLES as usize * 2];
                            let _ = encoder.encode_float(&silence_pcm, &mut encoded);
                            (davey::OPUS_SILENCE_PACKET.to_vec(), timestamp)
                        }
                    };
                    let header = rtp::header(sequence, timestamp, ssrc);
                    let wire = transport.as_mut().ok_or("Missing voice transport key")?.seal(&header, &data, now)?;
                    if let Some(socket) = &udp {
                        if udp_failures.send(socket, &wire, "Voice UDP send failed").is_err() {
                            if let Some(peer) = udp_peer
                                && let Some(fresh_udp) = rebind_udp(peer).await
                            {
                                debug!("voice UDP send outage triggered fast UDP reconnect");
                                qos_flow = None;
                                qos_wanted = None;
                                udp = Some(fresh_udp);
                                udp_failures.reset();
                            } else {
                                return Err("Voice UDP send failed");
                            }
                        }
                        outbound_audio_packets += 1;
                        outbound_audio_bytes += wire.len() as u64;
                        last_audio_timestamp = timestamp;
                        tally[4] += 1;
                    }
                    sequence = sequence.wrapping_add(1);
                }
                let playout_active = enabled && !control.self_deaf;
                if was_playout_active && !playout_active && playout.clear_for(session_gen) {
                    remote_speaking.clear();
                    let _ = playout.clear_all_streams_for(session_gen);
                    hub.clear_stream_audio();
                }
                was_playout_active = playout_active;
                // Per-user voice tracks for the clip buffer (`{userId}:voice`): local mic plus each consented remote speaker.
                for local in &sent_voice {
                    dc_clips::recorder().push_user_voice(own, local);
                }
                if playout_active {
                    while let Some((user_id, remote)) = playout.pop_user_clips_20ms() {
                        dc_clips::recorder().push_user_voice(user_id, &remote);
                    }
                } else {
                    playout.clear_clips_tap();
                }
                // Video never gates audio: every step here fails alone.
                secure = enabled && dave.media_secure();
                if !secure {
                    if let Some(sender) = video_sender.as_mut() {
                        sender.clear();
                    }
                    camera_sent_keyframe = false;
                }
                let visible = !offscreen.expired(hub.decode_paused(), now);
                let sink = hub.has_sink();
                let cameras = visible && sink;
                let refresh = now >= wants_video_at;
                // Keep the media default positive for speech even with no visible
                // cameras. Visibility can no longer be inferred from the default.
                if ws.is_some() && !resuming && !discovering && server_version >= 5
                    && transport.is_some() && (sink || sent_wants.is_some())
                    && (refresh || sources_changed || cameras != cameras_visible
                        || (cameras && hub.take_camera_change())) {
                    sources_changed = false;
                    let request = if cameras {
                        hub.camera_wants(&receivers, offscreen.grace(), now)
                    } else {
                        receivers.offscreen_camera_wants()
                    };
                    receivers.apply_camera_wants(&request, |user| decoders.remove(user));
                    if cameras != cameras_visible {
                        debug!(cameras, default_level = request.any, overrides = request.overrides.len(), "call camera subscription");
                        cameras_visible = cameras;
                    }
                    if refresh || sent_wants.as_ref() != Some(&request) {
                        text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::camera_sink_wants(&request)).await?;
                        wants_video_at = now + SINK_WANTS_INTERVAL;
                        sent_wants = Some(request);
                    }
                }
                if secure {
                    // Repairs that expired since the last packet; arrivals are handed over as they come.
                    video_tally[2] += receive::hand_over(&mut receivers, &mut decoders, &mut dave, now);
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
                            // Feedback is best effort: a failed send is only a lost datagram.
                            if let Ok(wire) = crypto.seal_rtcp(&header, &body)
                                && socket.try_send(&wire).is_ok()
                            {
                                udp_failures.sent_packets += 1;
                                udp_failures.sent_bytes += wire.len() as u64;
                            }
                        }
                    }
                }
                // Our camera: start, announce, stop.
                if let Some(device) = camera_wish.clone() {
                    if camera.is_none() && camera_task.is_none() && transport.is_some() && !discovering && !resuming {
                        let (frames, hub, own, overflow, dims, frames_count) = (
                            camera_send.clone(),
                            hub.clone(),
                            own,
                            camera_overflow.clone(),
                            Arc::clone(&camera_dims),
                            Arc::clone(&camera_frames_captured),
                        );
                        camera_task = Some(tokio::task::spawn_blocking(move || {
                            let device = (!device.is_empty()).then_some(device);
                            // This worker is the only producer. Once it sees a
                            // free slot, only the receiver can change capacity.
                            let queue = frames.clone();
                            Camera::start_paced(device.as_deref(), camera::Target::DEFAULT, move || queue.capacity() > 0, move |frame: CameraFrame| {
                                dims.0.store(frame.preview.width, Ordering::Relaxed);
                                dims.1.store(frame.preview.height, Ordering::Relaxed);
                                frames_count.fetch_add(1, Ordering::Relaxed);
                                hub.deliver(RemoteFrame { user: own, source: VideoSource::Camera, picture: frame.preview, colour: dc_media::Colour::default() });
                                if let Some(encoded) = frame.encoded
                                    && frames.try_send(encoded).is_err()
                                {
                                    overflow.store(true, Ordering::Release);
                                }
                            })
                            .map_err(|error| error.to_string())
                        }));
                    }
                    if camera_task.as_ref().is_some_and(|task| task.is_finished()) {
                        let task = camera_task.take().ok_or("Camera task missing")?;
                        match task.await {
                            Ok(Ok(started)) => {
                                camera = Some(started);
                                emit(&events, Event::VideoState { camera: true });
                            }
                            other => {
                                let reason = match other {
                                    Ok(Err(reason)) => reason,
                                    _ => "the camera task failed".to_owned(),
                                };
                                emit(&events, Event::CameraFailed { reason });
                                emit(&events, Event::VideoState { camera: false });
                                *shared.camera.lock().unwrap_or_else(|e| e.into_inner()) = None;
                                camera_wish = None;
                            }
                        }
                    }
                    if let Some(started) = &camera && started.finished() {
                        let reason = started.error().unwrap_or_else(|| "the camera stopped".to_owned());
                        emit(&events, Event::CameraFailed { reason });
                        *shared.camera.lock().unwrap_or_else(|e| e.into_inner()) = None;
                        camera_wish = None;
                    }
                }
                if camera_wish.is_none() && (camera.is_some() || camera_task.is_some() || video_announced) {
                    // A camera still opening closes as soon as it has opened.
                    camera_task = None;
                    camera = None;
                    video_sender = None;
                    camera_sent_keyframe = false;
                    remote_wants.reset();
                    camera_dims.0.store(0, Ordering::Relaxed);
                    camera_dims.1.store(0, Ordering::Relaxed);
                    while camera_frames.try_recv().is_ok() {}
                    if video_announced {
                        if !resuming {
                            text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::video(ssrc, None)).await?;
                        }
                        video_announced = false;
                    }
                    emit(&events, Event::VideoState { camera: false });
                }
                if camera.is_some() && !video_announced && ws.is_some() && transport.is_some() && !discovering && !resuming {
                    let mut sender = VideoSender::new(video_ssrc, rtx_ssrc, CAMERA_MIN_BITRATE, CALL_START_BITRATE, CAMERA_MAX_BITRATE);
                    if let Some(h264) = codecs.entry_for(VideoCodec::H264) {
                        sender.set_codec(
                            VideoCodec::H264,
                            h264.payload_type,
                            h264.rtx_payload_type,
                        );
                    }
                    sender.set_framerate(camera::FPS);
                    sender.set_camera_limit(camera_limit);
                    sender.set_keyframe_interval(keyframe_interval);
                    sender.set_round_trip(
                        loss_tracker
                            .receiver_rtt(video_ssrc, now)
                            .or_else(|| loss_tracker.receiver_rtt(ssrc, now)),
                    );
                    video_sender = Some(sender);
                    text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::video(ssrc, Some((video_ssrc, rtx_ssrc, Context::Call, None)))).await?;
                    video_announced = true;
                    debug!("camera announced");
                }
                if let Some(sender) = video_sender.as_mut() {
                    if sender.stale(now) {
                        sender.clear();
                        camera_sent_keyframe = false;
                    }
                    if camera_overflow.swap(false, Ordering::AcqRel) {
                        // An encoded picture found the channel full and is gone: restart from a keyframe.
                        debug!("camera picture queue full; asking for a keyframe");
                        camera_sent_keyframe = false;
                        if let Some(camera) = &camera {
                            camera.force_keyframe();
                        }
                    }
                    // The encoder follows the target, within what its picture size is given.
                    if let Some(bitrate) = sender.tick_rate(now) {
                        debug!(bitrate, "camera send rate steered");
                        if let Some(started) = &camera {
                            started.set_bitrate(bitrate);
                        }
                    }
                    if secure && sender.periodic_keyframe_due(now) && let Some(started) = &camera {
                        started.force_keyframe();
                    }
                }
                if secure && !was_secure && let Some(started) = &camera {
                    started.force_keyframe();
                }
                was_secure = secure;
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
                                last_audio_timestamp,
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
                        if video_announced
                            && video_ssrc != 0
                            && let Some(sender) = video_sender.as_ref()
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
                    emit(&events, Event::OutboundLoss { percent: update.percent });
                }
                if now >= inbound_loss_at {
                    inbound_loss_at = now + Duration::from_secs(1);
                    let percent = receivers.sample_inbound_audio_loss(now);
                    if inbound_loss != percent {
                        inbound_loss = percent;
                        emit(&events, Event::InboundAudioLoss { percent });
                    }
                }
                if now >= tally_at {
                    let (numbered, unnumbered) = receivers.transport_counts();
                    let counts = receivers.tally();
                    let (received, video_kbps) = counts.since(&last_received, now.saturating_duration_since(last_tally_at));
                    last_received = counts;
                    last_tally_at = now;
                    debug!(
                        video_packets = video_tally[0],
                        video_pictures = video_tally[2],
                        camera = camera.is_some(),
                        transport_cc_packets = numbered,
                        without_transport_cc = unnumbered,
                        video_kbps,
                        nacks_sent = received.nacks,
                        plis_sent = received.plis,
                        rtx_repaired = received.repaired,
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
                        "voice video tally"
                    );
                    if let Some(sender) = video_sender.as_ref() {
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
                            target = estimation.target,
                            encoder_rate = estimation.encoder_rate,
                            dropped_pictures = estimation.dropped_pictures,
                            "camera send-side estimation"
                        );
                    }
                    video_tally = [0; 3];
                    debug!(
                        received = tally[0],
                        opened = tally[1],
                        known = tally[2],
                        decrypted = tally[3],
                        sent = tally[4],
                        outbound_loss_pct = ?loss_tracker.current_percent(now),
                        inbound_audio_loss_pct = ?inbound_loss,
                        outbound_feedback = transport.as_ref().map_or(0, |t| t.sent.reports),
                        ready = dave.ready,
                        // Alone in a DAVE call nothing is keyed or sent until a peer joins: `waiting`, not stuck.
                        waiting = dave.waiting,
                        peers = dave.announced_peers(),
                        transitioning = dave.transitioning(),
                        secure_transport = transport.is_some(),
                        "voice packet tally"
                    );
                    tally = [0; 5];
                    let playout_snap = playout.stats_snapshot();
                    let receive = &playout.take_voice_report();
                    debug!(
                        speakers = receive.speakers,
                        target_delay_ms = receive.target_delay_ms,
                        buffer_level_ms = receive.buffer_level_ms,
                        packets = receive.since.packets_received,
                        lost = receive.since.packets_lost,
                        late = receive.since.packets_late,
                        fec_recovered = receive.since.fec_recovered,
                        flushes = receive.since.flushes,
                        concealed_ms = receive.since.concealed_samples / 48,
                        concealment_events = receive.since.concealment_events,
                        accelerated_ms = receive.since.accelerated_samples / 48,
                        expanded_ms = receive.since.expanded_samples / 48,
                        underrun_ms = receive.since.underrun_samples / 48,
                        mix_db = receive.mix.db(),
                        mix_clipped = receive.mix.clipped,
                        arrival_gap_max_ms = arrival_gap_max.as_millis() as u64,
                        underruns = playout_snap.underruns,
                        dropped_ingress = playout_snap.dropped_ingress,
                        "voice receive"
                    );
                    arrival_gap_max = Duration::ZERO;
                    tally_at = now + Duration::from_secs(5);
                }
                receive_drops.maybe_log(
                    now,
                    clients.len() + 1,
                    playout.known_ssrc_count(),
                    dave.decryptor_count(),
                );
                let local_speaking_changed = (local_activity > 0) != last_speakers.contains(&own);
                if local_speaking_changed || now >= speakers_at {
                    playout.speaking_users(&mut speaking_buf);
                    let mut current: BTreeSet<u64> = speaking_buf.iter().copied().collect();
                    if !controls.borrow().self_deaf {
                        remote_speaking.collect_active(now, &mut current);
                    }
                    if local_activity > 0 {
                        current.insert(own);
                    }
                    for user in last_speakers.difference(&current) {
                        dc_clips::recorder().push_speaking(*user, false);
                        emit(&events, Event::SpeakingChanged { user_id: *user, speaking: false });
                    }
                    for user in current.difference(&last_speakers) {
                        if *user == own || consented_clips.contains(user) {
                            dc_clips::recorder().push_speaking(*user, true);
                        }
                        emit(&events, Event::SpeakingChanged { user_id: *user, speaking: true });
                    }
                    // Global attenuation follows who speaks: this client, and anyone else.
                    let now_attenuating = (current.contains(&own), current.iter().any(|user| *user != own));
                    if presence.is_some() && now_attenuating != attenuating {
                        attenuating = now_attenuating;
                        dc_winaudio::attenuation().set_speaking(attenuating.0, attenuating.1);
                    }
                    last_speakers = current;
                    if now >= speakers_at {
                        speakers_at = now + Duration::from_millis(100);
                    }
                }
                if now >= stats_at {
                    let playout_snap = playout.stats_snapshot();
                    let cam_captured = camera_frames_captured.load(Ordering::Relaxed);
                    let cam_w = camera_dims.0.load(Ordering::Relaxed);
                    let cam_h = camera_dims.1.load(Ordering::Relaxed);
                    let video_snap = video_sender.as_ref().map(VideoSender::stats_snapshot);
                    let video_sources = receivers.video_sources_snapshot();
                    let sf_version = if dave.ready || dave.unencrypted() {
                        u32::from(dave.protocol())
                    } else {
                        0
                    };
                    if now >= fps_at {
                        let secs = now.saturating_duration_since(last_fps_at).as_secs_f32().max(0.25);
                        camera_fps = ((cam_captured.saturating_sub(prev_camera_frames)) as f32 / secs).round() as u32;
                        prev_camera_frames = cam_captured;
                        let total_enc = video_snap.as_ref().map_or(0, |v| v.frames_encoded);
                        encoded_fps = ((total_enc.saturating_sub(prev_encoded_frames)) as f32 / secs).round() as u32;
                        prev_encoded_frames = total_enc;
                        for src in &video_sources {
                            if let Some(dec) = decoders.video_stats(src.user) {
                                let prev = prev_decoded_frames.insert(src.user, dec.frames_decoded).unwrap_or(dec.frames_decoded);
                                let fps = ((dec.frames_decoded.saturating_sub(prev)) as f32 / secs).round() as u32;
                                decoded_fps.insert(src.user, fps);
                            }
                        }
                        last_fps_at = now;
                        fps_at = now + Duration::from_secs(1);
                    }

                    let est = video_sender.as_ref().map(|s| s.estimation(transport.as_ref()));
                    let avail_bitrate = est.as_ref().map_or(64_000, |e| e.target);
                    let delay_ms = est.as_ref().map_or(0, |e| e.delay_estimate);

                    let mut inbound: HashMap<u64, InboundUserStats> = HashMap::new();
                    for spk in &playout_snap.voice_speakers {
                        inbound.entry(spk.user).or_default().audio = Some(InboundAudioStats {
                            ssrc: spk.ssrc,
                            codec: "opus",
                            payload_type: rtp::OPUS_PAYLOAD_TYPE,
                            bytes_received: inbound_audio_bytes.get(&spk.ssrc).copied().unwrap_or(0),
                            packets_received: inbound_audio_packets
                                .get(&spk.ssrc)
                                .copied()
                                .unwrap_or(spk.stats.packets_received),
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
                    for src in &video_sources {
                        let dec = decoders.video_stats(src.user);
                        inbound.entry(src.user).or_default().video = Some(InboundVideoStats {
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
                            fps_decoded: decoded_fps.get(&src.user).copied().unwrap_or(0),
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

                    let audio_packets_lost = if ssrc != 0 {
                        loss_tracker.packets_lost(ssrc, now)
                    } else {
                        0
                    };
                    let audio_fraction_lost = if ssrc != 0 {
                        loss_tracker.fraction_lost(ssrc, now)
                    } else {
                        0.0
                    };
                    let video_packets_lost = video_snap
                        .as_ref()
                        .map_or(0, |vs| loss_tracker.packets_lost(vs.video_ssrc, now));
                    let rr_stats = loss_tracker.receiver_reports(now, avail_bitrate);

                    let out_audio = (ssrc != 0).then_some(OutboundAudioStats {
                        ssrc,
                        codec: "opus",
                        payload_type: rtp::OPUS_PAYLOAD_TYPE,
                        bitrate: 64_000,
                        bytes_sent: outbound_audio_bytes,
                        packets_sent: outbound_audio_packets,
                        packets_lost: audio_packets_lost,
                        fraction_lost: audio_fraction_lost,
                        frames_captured: outbound_audio_frames,
                        audio_level: local_audio_level,
                        audio_detected: input_reported,
                        encrypt_success_count: local_audio_encrypt_ok,
                        encrypt_failure_count: 0,
                        secure_frames_protocol_version: sf_version,
                    });
                    let out_video = video_snap.as_ref().map(|vs| OutboundVideoStats {
                        ssrc: vs.video_ssrc,
                        rtx_ssrc: vs.rtx_ssrc,
                        codec: "H264",
                        payload_type: video_sender
                            .as_ref()
                            .map_or(rtp::H264_PAYLOAD_TYPE, VideoSender::payload_type),
                        bitrate_target: avail_bitrate,
                        bitrate_actual: est.as_ref().map_or(0, |e| e.encoder_rate),
                        bytes_sent: vs.bytes_sent,
                        packets_sent: vs.packets_sent,
                        packets_lost: video_packets_lost,
                        width: cam_w,
                        height: cam_h,
                        fps_encoded: encoded_fps,
                        frames_encoded: vs.frames_encoded,
                        frames_delivered: cam_captured,
                        encode_busy_us: camera.as_ref().map_or(0, Camera::encode_busy_us),
                        sampled_at: Some(now.into_std()),
                        frames_dropped: est.as_ref().map_or(0, |e| e.dropped_pictures),
                        key_frames_encoded: vs.keyframes_encoded,
                        qp_sum: 0,
                        nacks: vs.nacks,
                        plis: vs.plis,
                        firs: 0,
                        encoder_implementation_name: Some("OpenH264".into()),
                        average_encode_time_ms: 0.0,
                        encrypt_success_count: vs.frames_encoded,
                        encrypt_failure_count: 0,
                        secure_frames_protocol_version: sf_version,
                    });
                    let camera_stat = camera.as_ref().map(|_| CameraStats {
                        device_name: camera_wish
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        width: cam_w,
                        height: cam_h,
                        fps: camera_fps,
                        frames_captured: cam_captured,
                        frames_dropped: 0,
                        captured: true,
                        encoded: video_snap.is_some(),
                    });
                    let local_address = udp
                        .as_ref()
                        .and_then(|s| s.local_addr().ok())
                        .map(|a| a.to_string());
                    let mode_str = transport.as_ref().map(|t| t.mode_name().to_string());

                    if playout.is_current_session(session_gen) {
                        shared.rtc_stats.update(|snap| {
                        snap.connected = enabled || waiting;
                        snap.remote_video_wants = remote_wants.state();
                        snap.transport = TransportStats {
                            hostname: Some(diag_host.clone()),
                            local_address,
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
                            mode: mode_str,
                            secure_frames_protocol_version: sf_version,
                            output_device_underruns: playout_snap.underruns,
                            receiver_reports: rr_stats,
                        };
                        snap.outbound = OutboundStats {
                            audio: out_audio,
                            video: out_video,
                        };
                        snap.camera = camera_stat;
                        snap.inbound = inbound;
                        });
                    }
                    stats_at = now + Duration::from_millis(250);
                }
            },
            result = async { match &udp { Some(socket) => socket.recv(&mut packet).await, None => std::future::pending().await } } => {
                let length = match result {
                    Ok(length) => length,
                    Err(error) if transient_receive(&error) => continue,
                    Err(_) => return Err("Voice UDP receive failed"),
                };
                if length > MAX_PACKET {
                    continue;
                }
                last_inbound_at = Instant::now();
                if discovering {
                    let Ok((address, port)) = rtp::discovery_response(&packet[..length], ssrc) else {
                        continue;
                    };
                    let elapsed_ms = discovery_started.elapsed().as_millis() as u64;
                    routing_time_ms = Some(elapsed_ms);
                    log_ws_stage_ok("call", "udp_discovery", &diag_host, diag_port, elapsed_ms, None);
                    let mode = mode.ok_or("Missing voice encryption mode")?;
                    text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::select_protocol(address, port, mode, &credentials.rtc_connection_id, &codecs)).await?;
                    emit(&events, Event::ProtocolSelected);
                    discovering = false;
                    continue;
                }
                inbound_packets += 1;
                inbound_bytes += length as u64;
                tally[0] += 1;
                if tally[0] <= 2 {
                    debug!(length, first = packet[0], second = packet[1], "voice packet received");
                }
                if rtp::is_keepalive(&packet[..length]) {
                    if let Some(ms) = udp_ping.echo(&packet[..length], last_inbound_at) {
                        receivers.set_path(udp_ping.path());
                        ping_ms = Some(ms.round() as u64);
                        emit(&events, Event::Ping { ms });
                    }
                    continue;
                }
                let Some(crypto) = &transport else { continue };
                if rtp::is_rtcp(&packet[..length]) {
                    let now = Instant::now();
                    if let Some(compound) = crypto.open_rtcp(&packet[..length]) {
                        receivers.sender_reports(&compound, now);
                        let mut our_ssrcs = [0u32; 3];
                        let mut n_ssrcs = 0;
                        if ssrc != 0 {
                            our_ssrcs[n_ssrcs] = ssrc;
                            n_ssrcs += 1;
                        }
                        if video_announced && video_ssrc != 0 {
                            our_ssrcs[n_ssrcs] = video_ssrc;
                            n_ssrcs += 1;
                        }
                        if video_announced && rtx_ssrc != 0 {
                            our_ssrcs[n_ssrcs] = rtx_ssrc;
                            n_ssrcs += 1;
                        }
                        let mut resolved_twcc = Vec::new();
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
                                if first_twcc {
                                    debug!(
                                        "transport-wide feedback received; send-side estimation runs"
                                    );
                                }
                            }
                        }
                        if saw_rr && let Some(update) = loss_tracker.poll_emit(now, true) {
                            emit(&events, Event::OutboundLoss { percent: update.percent });
                        }
                        // A viewer of our camera: keyframe requests, repairs and rate hints; and the transport-wide
                        // feedback of everything this connection sent.
                        if let Some(sender) = video_sender.as_mut()
                            && let Some(feedback) = rtp::feedback(&compound, sender.video_ssrc())
                            && video_announced
                            && dave.media_secure()
                        {
                            if let Some(crypto) = transport.as_ref() {
                                sender.set_in_flight(crypto.sent.in_flight());
                            }
                            sender.set_round_trip(
                                loss_tracker
                                    .receiver_rtt(sender.video_ssrc(), now)
                                    .or_else(|| loss_tracker.receiver_rtt(ssrc, now)),
                            );
                            if sender.feedback_resolved(&feedback, &resolved_twcc, now)
                                && let Some(started) = &camera
                            {
                                started.force_keyframe();
                            }
                        }
                    } else if length >= 12 {
                        decryption_failures += 1;
                    }
                    continue;
                }
                let Some(rtp) = crypto.open(&packet[..length]) else {
                    if length >= 12 {
                        decryption_failures += 1;
                    }
                    continue;
                };
                let arrived = Instant::now();
                receivers.observe_transport(rtp.ssrc, rtp.transport_sequence, arrived);
                if rtp.payload_type != rtp::OPUS_PAYLOAD_TYPE {
                    // Video and its retransmissions; ignored while nobody wants pictures.
                    if dave.media_ready() && (dave.media_secure() || !dave.unencrypted()) && hub.has_sink() {
                        video_tally[0] += 1;
                        let now = arrived;
                        receivers.push(rtp, now);
                        if secure {
                            video_tally[2] += receive::hand_over(&mut receivers, &mut decoders, &mut dave, now);
                            // NACK for a hole and PLI for a lost chain go as soon as they are due, not on the tick.
                            if let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                                for (header, body) in receivers.feedback(ssrc, now) {
                                    if let Ok(wire) = crypto.seal_rtcp(&header, &body)
                                        && socket.try_send(&wire).is_ok()
                                    {
                                        udp_failures.sent_packets += 1;
                                        udp_failures.sent_bytes += wire.len() as u64;
                                    }
                                }
                            }
                        }
                    }
                    continue;
                }
                receivers.observe_audio(rtp.ssrc, rtp.sequence, rtp.timestamp, arrived);
                if let Some((sequence, at)) = last_audio.insert(rtp.ssrc, (rtp.sequence, arrived))
                    && rtp.sequence == sequence.wrapping_add(1)
                {
                    arrival_gap_max = arrival_gap_max.max(arrived.saturating_duration_since(at));
                }
                *inbound_audio_packets.entry(rtp.ssrc).or_default() += 1;
                *inbound_audio_bytes.entry(rtp.ssrc).or_default() += rtp.payload.len() as u64;
                tally[1] += 1;
                let Some(user) = playout.user_for_ssrc(rtp.ssrc) else {
                    if !controls.borrow().self_deaf {
                        receive_drops.record_unknown_ssrc(rtp.ssrc);
                    }
                    continue;
                };
                tally[2] += 1;
                if controls.borrow().self_deaf || !dave.media_ready() {
                    continue;
                }
                if !dave.admits(user) {
                    receive_drops.record_not_dave_member();
                    continue;
                }
                let opus = match dave.decrypt(user, davey::MediaType::AUDIO, &rtp.payload) {
                    Ok(opus) => opus,
                    Err(reason) => {
                        decryption_failures += 1;
                        receive_drops.record_decrypt_failure(reason);
                        if resumed_audio.failed(user, arrived) {
                            return Err("Audio stays undecryptable after a resume; connecting again");
                        }
                        continue;
                    }
                };
                tally[3] += 1;
                resumed_audio.decrypted(user);
                remote_speaking.on_audio_packet(user, &opus, arrived);
                let _ = playout.push_packet_for(session_gen, rtp.ssrc, rtp.sequence, rtp.timestamp, &opus);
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
                        log_ws_close("call", &diag_host, diag_port, connect_started.elapsed().as_millis() as u64, code, reason_len);
                        if transport.is_some() && close_code_is_resumable(code) {
                            ws = None;
                            reconnect = Some("Voice socket closed; resuming");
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
                            "call",
                            "ws_close",
                            &diag_host,
                            diag_port,
                            connect_started.elapsed().as_millis() as u64,
                            &sanitized_ws_error(&err),
                        );
                        ws = None;
                        reconnect = Some("Voice socket failed; rejoin the call");
                        continue;
                    }
                    _ => {
                        log_ws_close("call", &diag_host, diag_port, connect_started.elapsed().as_millis() as u64, u16::from(CloseCode::Abnormal), 0);
                        ws = None;
                        reconnect = Some("Voice socket failed; rejoin the call");
                        continue;
                    }
                };
                if signal_window.elapsed() > Duration::from_secs(1) {
                    signal_window = Instant::now();
                    signal_count = 0;
                }
                signal_count += 1;
                if signal_count > 256 {
                    return Err("Voice signaling exceeded the bounded processing rate");
                }
                match event {
                    Message::Text(body) => {
                        let mut message = signal::parse_text(&body)?;
                        if let Some(seq) = message.seq {
                            seq_ack = seq;
                        }
                        let data = &mut message.d;
                        debug!(op = message.raw_op, "voice signaling op received");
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
                                    "call",
                                    "op8_hello",
                                    &diag_host,
                                    diag_port,
                                    connect_started.elapsed().as_millis() as u64,
                                    tls_version,
                                );
                            }
                            Some(VoiceOp::HeartbeatAck) => {
                                if signal::acknowledges(awaiting_ack, 0, data["t"].as_u64()) {
                                    let ms = heartbeat_sent.elapsed().as_secs_f64() * 1000.;
                                    if !udp_ping.answers(Instant::now()) {
                                        ping_ms = Some(ms.round() as u64);
                                        emit(&events, Event::Ping { ms });
                                    }
                                    if expedited.take().is_some() {
                                        debug!("expedited voice heartbeat succeeded");
                                    }
                                    awaiting_ack = None;
                                    last_healthy_at = Instant::now();
                                    // A healthy resumed socket renews the consecutive resume budget.
                                    if !resuming {
                                        resume_attempts = 0;
                                    }
                                }
                            }
                            Some(VoiceOp::Ready) => {
                                if udp.is_some() {
                                    return Err("Unexpected voice transport replacement; rejoin the call");
                                }
                                let ready = signal::ready(data)?;
                                if !rtp::public_ip(ready.ip) {
                                    return Err("Voice server advertised a nonpublic address");
                                }
                                log_ws_stage_ok(
                                    "call",
                                    "op2_ready",
                                    &diag_host,
                                    diag_port,
                                    connect_started.elapsed().as_millis() as u64,
                                    None,
                                );
                                ssrc = ready.ssrc;
                                video_ssrc = ready.video_ssrc;
                                camera_limit = CAMERA_MAX_BITRATE;
                                remote_wants.reset();
                                rtx_ssrc = ready.rtx_ssrc;
                                mode = Some(ready.mode);
                                if server_version >= 6 {
                                    text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::backend_version()).await?;
                                }
                                emit(&events, Event::State(RtcState::RtcConnecting));
                                let peer = SocketAddr::new(ready.ip, ready.port);
                                let socket = UdpSocket::bind(if ready.ip.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })
                                    .await
                                    .map_err(|_| "Could not bind voice UDP socket")?;
                                tune_udp_socket(&socket);
                                socket
                                    .connect(peer)
                                    .await
                                    .map_err(|_| "Could not connect voice UDP socket")?;
                                let _ = socket.try_send(&rtp::discovery_request(ssrc));
                                udp_peer = Some(peer);
                                udp = Some(socket);
                                discovering = true;
                                discovery_started = Instant::now();
                                discovery_retry_at = discovery_started + discovery_retry(Duration::ZERO);
                                discovery_deadline = discovery_started + DISCOVERY_TIMEOUT;
                            }
                            Some(VoiceOp::SelectProtocolAck) => {
                                if transport.is_some() || udp.is_none() || discovering {
                                    return Err("Unexpected voice session description");
                                }
                                let mode = mode.ok_or("Unexpected voice session description")?;
                                if let Some(interval) = signal::keyframe_interval(data) {
                                    keyframe_interval = interval;
                                    debug!(interval, "voice keyframe interval");
                                }
                                media_session_id = data["media_session_id"].as_str().map(str::to_owned);
                                // `ea(dave_protocol_version)`, then `_ensureDaveProtocolVersionAllowed("init")`.
                                let dave_version = signal::dave_version(&data["dave_protocol_version"]);
                                if dave_version.is_none() {
                                    return Ok(refuse(&mut ws, close::DAVE_INVALID_MESSAGE, "op 4 dave_protocol_version").await);
                                }
                                if !signal::dave_version_allowed(DaveAt::Init, dave_version, credentials.stage) {
                                    return Ok(refuse(&mut ws, close::DAVE_DOWNGRADE_REFUSED, DaveAt::Init.as_str()).await);
                                }
                                let key = signal::session_description(data, mode)?;
                                transport = Some(Transport::with_codecs(
                                    mode,
                                    &key,
                                    codecs.payload_types(),
                                ));
                                secured_at = Some(Instant::now());
                                last_healthy_at = Instant::now();
                                log_ws_stage_ok(
                                    "call",
                                    "op4_session_description",
                                    &diag_host,
                                    diag_port,
                                    connect_started.elapsed().as_millis() as u64,
                                    tls_version,
                                );
                                // Register the audio SSRC without sending media.
                                text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::speaking(false, ssrc)).await?;
                                if dave_version == Some(0) {
                                    // A Stage channel without end-to-end encryption: no key package, media passes through.
                                    debug!("DAVE protocol version 0: media is not end-to-end encrypted");
                                    dave.start_unencrypted();
                                    stage_switch.note_unencrypted(&dave);
                                } else {
                                    send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Binary(dave.key_package()?.into())).await?;
                                }
                                // Use the same visibility and per-camera policy on the first tick.
                                sent_wants = None;
                                wants_video_at = Instant::now();
                            }
                            Some(VoiceOp::SessionUpdate) => {
                                if let Some(interval) = signal::keyframe_interval(data) {
                                    keyframe_interval = interval;
                                    if let Some(sender) = video_sender.as_mut() {
                                        sender.set_keyframe_interval(interval);
                                    }
                                    debug!(interval, "voice keyframe interval");
                                }
                            }
                            Some(VoiceOp::Speaking) => {
                                debug!(ssrc = data["ssrc"].as_u64(), "voice speaking op");
                                let user = signal::id(data, "user_id")?;
                                if user != own && dave.admits(user) {
                                    let value = u32::try_from(signal::number(data, "ssrc")?).map_err(|_| "Invalid voice SSRC")?;
                                    if value != 0
                                        && let Err(error) = playout.announce_for(session_gen, user, value)
                                    {
                                        // Modules 510098 `createUser` and 695212 `UPDATE_SSRC`: refuse a colliding
                                        // audio SSRC without ending the call.
                                        warn!(error, "voice source refused");
                                    }
                                    if !controls.borrow().self_deaf
                                        && let Some(voice_speaking) = activity::parse_speaking_voice(&data["speaking"])
                                    {
                                        remote_speaking.on_speaking_op(user, voice_speaking, Instant::now());
                                    }
                                }
                            }
                            Some(VoiceOp::Flags) => {
                                if let (Ok(user_id), Some(flags)) =
                                    (signal::id(data, "user_id"), data["flags"].as_u64())
                                {
                                    let allow = (flags & 2) != 0;
                                    if allow {
                                        consented_clips.insert(user_id);
                                    } else {
                                        consented_clips.remove(&user_id);
                                        dc_clips::recorder().push_speaking(user_id, false);
                                    }
                                    let _ = playout.set_user_clips_for(session_gen, user_id, allow);
                                    emit(&events, Event::Flags { user_id, flags });
                                }
                            }
                            Some(VoiceOp::ClientConnect) => {
                                let ids = signal::client_connect(data, dave.unencrypted())?;
                                for user in &ids {
                                    if *user != own && clients.insert(*user) {
                                        emit(&events, Event::ClientConnected { user_id: *user });
                                    }
                                }
                                let was_ready = dave.ready;
                                if dave.connect(&ids)? {
                                    if was_ready {
                                        dave.ready = true;
                                    } else {
                                        deadline = Some(Instant::now() + NEGOTIATION);
                                        let _ = playout.clear_for(session_gen);
                                        remote_speaking.clear();
                                    }
                                }
                            }
                            Some(VoiceOp::ClientDisconnect) => {
                                let user = signal::id(data, "user_id")?;
                                let _ = playout.remove_for(session_gen, user);
                                remote_speaking.remove(user);
                                consented_clips.remove(&user);
                                dc_clips::recorder().push_speaking(user, false);
                                let _ = playout.set_user_clips_for(session_gen, user, false);
                                receivers.remove(user);
                                sources_changed = true;
                                decoders.remove(user);
                                if clients.remove(&user) {
                                    emit(&events, Event::ClientDisconnected { user_id: user });
                                }
                                let was_group_member = dave.is_group_member(user);
                                let was_ready = dave.ready;
                                if dave.disconnect(user)? {
                                    if was_ready {
                                        // The rest still share the current epoch until the SFU commits removal (including 2 -> 1).
                                        dave.ready = true;
                                        if dave.settled() && !resuming {
                                            deadline = None;
                                        }
                                    } else if was_group_member {
                                        deadline = Some(Instant::now() + RENEGOTIATION);
                                        let _ = playout.clear_for(session_gen);
                                        remote_speaking.clear();
                                    }
                                }
                            }
                            Some(VoiceOp::DavePrepareTransition) => {
                                let version = signal::dave_version(&data["protocol_version"]);
                                if version.is_none() || signal::dave_version(&data["transition_id"]).is_none() {
                                    return Ok(refuse(&mut ws, close::DAVE_INVALID_MESSAGE, "op 21").await);
                                }
                                if !signal::dave_version_allowed(DaveAt::Transition, version, credentials.stage) {
                                    return Ok(refuse(&mut ws, close::DAVE_DOWNGRADE_REFUSED, DaveAt::Transition.as_str()).await);
                                }
                                let id = signal::transition(data)?;
                                let now = Instant::now();
                                let mut media = CallSwitchMedia {
                                    video_sender: &mut video_sender,
                                    camera_frames: &mut camera_frames,
                                    camera_sent_keyframe: &mut camera_sent_keyframe,
                                    capture: &capture,
                                    playout: &playout,
                                    session_gen,
                                    remote_speaking: &mut remote_speaking,
                                    receivers: &mut receivers,
                                    decoders: &mut decoders,
                                    secure: &mut secure,
                                    was_secure: &mut was_secure,
                                    transport_ready: transport.is_some() && !discovering,
                                };
                                let effect = apply_call_prepare_transition(
                                    &mut stage_switch,
                                    &mut dave,
                                    id,
                                    CallTransitionState {
                                        resuming,
                                        ready_announced: &mut ready_announced,
                                        deadline: &mut deadline,
                                        now,
                                    },
                                    &mut media,
                                )?;
                                if effect.force_keyframe && let Some(started) = &camera {
                                    started.force_keyframe();
                                }
                                if effect.send_pli && let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                                    for (header, body) in receivers.feedback(ssrc, now) {
                                        if let Ok(wire) = crypto.seal_rtcp(&header, &body)
                                            && socket.try_send(&wire).is_ok()
                                        {
                                            udp_failures.sent_packets += 1;
                                            udp_failures.sent_bytes += wire.len() as u64;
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
                                let mut media = CallSwitchMedia {
                                    video_sender: &mut video_sender,
                                    camera_frames: &mut camera_frames,
                                    camera_sent_keyframe: &mut camera_sent_keyframe,
                                    capture: &capture,
                                    playout: &playout,
                                    session_gen,
                                    remote_speaking: &mut remote_speaking,
                                    receivers: &mut receivers,
                                    decoders: &mut decoders,
                                    secure: &mut secure,
                                    was_secure: &mut was_secure,
                                    transport_ready: transport.is_some() && !discovering,
                                };
                                let effect = apply_call_execute_transition(
                                    &mut stage_switch,
                                    &mut dave,
                                    id,
                                    CallTransitionState {
                                        resuming,
                                        ready_announced: &mut ready_announced,
                                        deadline: &mut deadline,
                                        now,
                                    },
                                    &mut media,
                                )?;
                                if effect.force_keyframe && let Some(started) = &camera {
                                    started.force_keyframe();
                                }
                                if effect.send_pli && let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                                    for (header, body) in receivers.feedback(ssrc, now) {
                                        if let Ok(wire) = crypto.seal_rtcp(&header, &body)
                                            && socket.try_send(&wire).is_ok()
                                        {
                                            udp_failures.sent_packets += 1;
                                            udp_failures.sent_bytes += wire.len() as u64;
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
                                if !signal::dave_version_allowed(DaveAt::Epoch, version, credentials.stage) {
                                    return Ok(refuse(&mut ws, close::DAVE_DOWNGRADE_REFUSED, DaveAt::Epoch.as_str()).await);
                                }
                                if signal::number(data, "epoch")? == 1 {
                                    let mut media = CallSwitchMedia {
                                        video_sender: &mut video_sender,
                                        camera_frames: &mut camera_frames,
                                        camera_sent_keyframe: &mut camera_sent_keyframe,
                                        capture: &capture,
                                        playout: &playout,
                                        session_gen,
                                        remote_speaking: &mut remote_speaking,
                                        receivers: &mut receivers,
                                        decoders: &mut decoders,
                                        secure: &mut secure,
                                        was_secure: &mut was_secure,
                                        transport_ready: transport.is_some() && !discovering,
                                    };
                                    let _ = apply_call_prepare_epoch(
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
                                    return Err("Unexpected voice resumption");
                                }
                                // `handleResumed` (`921747.js`): reset resume backoff and restore signaling cleanly.
                                resuming = false;
                                resume_attempts = 0;
                                last_healthy_at = Instant::now();
                                wants_video_at = Instant::now();
                                resumed_audio = ResumedAudio {
                                    resumed: true,
                                    ..Default::default()
                                };
                                info!(
                                    media_silent_ms = last_inbound_at.elapsed().as_millis() as u64,
                                    seq_ack,
                                    epoch = dave.session.epoch().map(|epoch| epoch.as_u64()),
                                    group_ready = dave.ready,
                                    decryptors = dave.decryptor_count(),
                                    announced = dave.announced_peers(),
                                    "voice session resumed in place"
                                );
                                if dave.settled() || dave.waiting {
                                    deadline = None;
                                }
                                text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::speaking(send_pacer.speaking(), ssrc)).await?;
                            }
                            Some(VoiceOp::MediaSinkWants) => {
                                remote_wants.observe(data, std::time::Instant::now());
                                camera_limit = crate::video::camera_wants::encoder_limit(
                                    signal::camera_level(data, video_ssrc), CAMERA_MIN_BITRATE, CAMERA_MAX_BITRATE,
                                );
                                if let Some(sender) = video_sender.as_mut() {
                                    sender.set_camera_limit(camera_limit);
                                }
                            }
                            Some(VoiceOp::Video) => {
                                // Another participant's sources: their audio SSRC, and their camera if they send one.
                                let remote = signal::remote_video(data)?;
                                if remote.user != own {
                                    if remote.audio_ssrc != 0
                                        && dave.admits(remote.user)
                                        && let Err(error) = playout.announce_for(session_gen, remote.user, remote.audio_ssrc)
                                    {
                                        warn!(error, "voice source refused");
                                    }
                                    sources_changed = true;
                                    if let Err(error) = receivers.announce_camera(&remote, |user| decoders.remove(user)) {
                                        debug!(error, "video source refused");
                                    }
                                }
                            }
                            // `sfu-update` (`_handleSfuUpdate`): the media server to send to.
                            Some(VoiceOp::SfuUpdate) => match signal::sfu_update(data) {
                                Ok(None) => debug!("SFU endpoint cleared; media keeps its current server"),
                                Ok(Some((ip, port))) if rtp::public_ip(ip) && udp.is_some() => {
                                    let peer = SocketAddr::new(ip, port);
                                    if udp_peer != Some(peer) {
                                        // `setUdpEndpoint`; a failed retarget is NO_ROUTE.
                                        let Some(fresh_udp) = rebind_udp(peer).await else {
                                            return Err(no_route(&mut ws, &events, credentials.report_no_route, "sfu retarget").await);
                                        };
                                        debug!("voice media retargeted to another SFU endpoint");
                                        qos_flow = None;
                                        qos_wanted = None;
                                        udp = Some(fresh_udp);
                                        udp_peer = Some(peer);
                                        udp_failures.reset();
                                    }
                                }
                                _ => debug!("SFU update ignored"),
                            },
                            // Session updates, versions, flags, platform: logged (`Unhandled op`).
                            _ => debug!(op = message.raw_op, "voice signaling op ignored"),
                        }
                    }
                    Message::Binary(bytes) => {
                        let Ok(frame) = signal::parse_binary(&bytes) else {
                            return Ok(refuse(&mut ws, close::DAVE_INVALID_MESSAGE, "binary frame shorter than its header").await);
                        };
                        debug!(op = frame.op, "voice binary op received");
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
                                        ready_announced = false;
                                        let _ = playout.clear_for(session_gen);
                                        remote_speaking.clear();
                                        dave.reset()?;
                                        deadline = Some(Instant::now() + RENEGOTIATION);
                                        send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Binary(dave.key_package()?.into())).await?;
                                    }
                                }
                            }
                            op if op == VoiceOp::MlsPrepareCommitTransition as u8 || op == VoiceOp::MlsWelcome as u8 => {
                                match dave.group_changed(op, frame.payload) {
                                    Ok(None) => {
                                        debug!(op, "DAVE commit ignored while awaiting welcome");
                                        if !dave.settled() {
                                            deadline.get_or_insert_with(|| Instant::now() + RENEGOTIATION);
                                        }
                                    }
                                    Ok(Some(id)) => {
                                        ready_announced = false;
                                        if id != 0 {
                                            text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::transition_ready(id)).await?;
                                        }
                                        let now = Instant::now();
                                        let mut media = CallSwitchMedia {
                                            video_sender: &mut video_sender,
                                            camera_frames: &mut camera_frames,
                                            camera_sent_keyframe: &mut camera_sent_keyframe,
                                            capture: &capture,
                                            playout: &playout,
                                            session_gen,
                                            remote_speaking: &mut remote_speaking,
                                            receivers: &mut receivers,
                                            decoders: &mut decoders,
                                            secure: &mut secure,
                                            was_secure: &mut was_secure,
                                            transport_ready: transport.is_some() && !discovering,
                                        };
                                        if stage_switch.finish(&dave, &mut media) && secure {
                                            if let Some(started) = &camera {
                                                started.force_keyframe();
                                            }
                                            if let (Some(crypto), Some(socket)) = (transport.as_mut(), udp.as_ref()) {
                                                for (header, body) in receivers.feedback(ssrc, now) {
                                                    if let Ok(wire) = crypto.seal_rtcp(&header, &body)
                                                        && socket.try_send(&wire).is_ok()
                                                    {
                                                        udp_failures.sent_packets += 1;
                                                        udp_failures.sent_bytes += wire.len() as u64;
                                                    }
                                                }
                                            }
                                        }
                                        if dave.settled() {
                                            if !resuming {
                                                deadline = None;
                                            }
                                        } else {
                                            if !dave.media_ready() {
                                                let _ = playout.clear_for(session_gen);
                                                remote_speaking.clear();
                                            }
                                            deadline = Some(now + RENEGOTIATION);
                                        }
                                    }
                                    Err(_) => {
                                        ready_announced = false;
                                        let [first, second, ..] = *frame.payload else {
                                            return Err("Truncated DAVE transition");
                                        };
                                        let id = u16::from_be_bytes([first, second]);
                                        text_or_resume(&mut ws, &mut reconnect, transport.is_some(), signal::invalid_commit_welcome(id)).await?;
                                        dave.reset()?;
                                        send_or_resume(&mut ws, &mut reconnect, transport.is_some(), Message::Binary(dave.key_package()?.into())).await?;
                                        let _ = playout.clear_for(session_gen);
                                        remote_speaking.clear();
                                        deadline = Some(Instant::now() + RENEGOTIATION);
                                    }
                                }
                            }
                            // `Unhandled op`: logged, never fatal.
                            op => debug!(op, "voice binary op ignored"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_udp_errors_keep_the_call() {
        use std::io::{Error, ErrorKind};
        assert!(transient_receive(&Error::from(ErrorKind::ConnectionReset)));
        assert!(transient_receive(&Error::from(ErrorKind::WouldBlock)));
        assert!(transient_receive(&Error::from(
            ErrorKind::ConnectionAborted
        )));
        #[cfg(windows)]
        {
            for code in [10040, 10050, 10051, 10053, 10065] {
                assert!(
                    transient_receive(&Error::from_raw_os_error(code)),
                    "Windows error {code} must be treated as transient"
                );
            }
        }
        assert!(!transient_receive(&Error::from(
            ErrorKind::PermissionDenied
        )));
    }

    #[test]
    fn heartbeat_times_out_after_one_missed_ack_or_at_an_expedited_deadline() {
        let start = Instant::now();
        let tick = start + Duration::from_secs(13);
        assert_eq!(beat(start, tick, false, None), Beat::Wait);
        assert_eq!(beat(tick, tick, false, None), Beat::Send);
        assert_eq!(
            beat(tick, tick, true, None),
            Beat::TimedOut,
            "one unacknowledged heartbeat by the next tick"
        );
        let deadline = start + Duration::from_secs(5);
        assert_eq!(beat(start, tick, true, Some(deadline)), Beat::Wait);
        assert_eq!(beat(deadline, tick, true, Some(deadline)), Beat::TimedOut);
        assert_eq!(
            beat(tick, tick, true, Some(tick + Duration::from_secs(10))),
            Beat::Skip,
            "a pending expedited heartbeat has its own deadline"
        );
    }

    #[test]
    fn close_code_resumability_matches_official_rtc_control_socket() {
        assert!(!close_code_is_resumable(close::AUTHENTICATION_FAILED));
        assert!(!close_code_is_resumable(close::INVALID_SESSION));
        assert!(!close_code_is_resumable(close::SERVER_NOT_FOUND));
        assert!(!close_code_is_resumable(CLOSE_DISCONNECTED));
        assert!(!close_code_is_resumable(close::SERVER_CRASH));
        assert!(!close_code_is_resumable(4800));
        assert!(!close_code_is_resumable(4805));
        assert!(close_code_is_resumable(1000));
        assert!(close_code_is_resumable(1001));
        assert!(close_code_is_resumable(1006));
        assert!(close_code_is_resumable(4009));
    }

    #[test]
    fn ws_resume_backoff_stays_bounded_within_official_window() {
        for attempt in 0..8 {
            let d = ws_resume_backoff(attempt);
            assert!(
                d >= Duration::from_millis(500) && d <= Duration::from_secs(5),
                "attempt {attempt} delay {d:?} out of bounds"
            );
        }
    }

    /// The other members only hear packets near the channel's bitrate: 20 ms at 64 kb/s VBR stays far under the
    /// 1275 bytes Serein's 510 kb/s CBR sent, which the voice server forwarded to no one.
    #[test]
    fn opus_profile_stays_near_the_channels_bitrate() {
        let mut encoder = encoder().unwrap();
        let mut out = [0u8; 1275];
        let mut total = 0;
        for frame in 0..50 {
            let stereo: Vec<f32> = (0..1920)
                .map(|i| (((frame * 960 + i / 2) as f32) * 0.05).sin() * 0.3)
                .collect();
            total += encoder.encode_float(&stereo, &mut out).unwrap();
        }
        // One second of audio: 64 kb/s is 8000 bytes; VBR may run somewhat over on a pure tone.
        assert!(total < 12_000, "{total} bytes in a second"); // In-band FEC planned for the client's 30 % (`fec: !0, packetLossRate: .3`), no DTX.
        assert!(encoder.get_inband_fec().unwrap());
        assert_eq!(encoder.get_packet_loss_perc().unwrap(), 30);
        assert!(!encoder.get_dtx().unwrap());
    }

    #[test]
    fn diagnostic_logs_include_stage_host_and_elapsed_without_secrets_ids_or_nat_ip() {
        struct Capture(Arc<Mutex<Vec<String>>>);
        impl tracing::Subscriber for Capture {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }
            fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                struct Visitor(String);
                impl tracing::field::Visit for Visitor {
                    fn record_debug(
                        &mut self,
                        field: &tracing::field::Field,
                        value: &dyn std::fmt::Debug,
                    ) {
                        use std::fmt::Write;
                        let _ = write!(self.0, "{}={:?} ", field.name(), value);
                    }
                }
                let mut visitor = Visitor(String::new());
                event.record(&mut visitor);
                self.0.lock().unwrap().push(visitor.0);
            }
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
        }

        let captured = Arc::new(Mutex::new(Vec::new()));
        let _guard = tracing::subscriber::set_default(Capture(Arc::clone(&captured)));

        let join = crate::Join {
            endpoint: "c-ams01-abcd.discord.media:2096".into(),
            token: "SECRET_VOICE_TOKEN_ABC".into(),
            session_id: "SECRET_SESSION_XYZ".into(),
            server_id: 987654321012345,
            channel_id: 876543210987654,
            user_id: 765432109876543,
            stage: false,
            rtc_connection_id: crate::rtc_connection_id(),
            report_no_route: true,
        };
        tracing::debug!(?join, "join struct debug");

        let (host, port) = ws_target("wss://c-ams01-abcd.discord.media:2096/?v=9").unwrap();
        assert_eq!((host.as_str(), port), ("c-ams01-abcd.discord.media", 2096));

        for stage in [
            "dns",
            "tcp",
            "tls_ws",
            "op8_hello",
            "op2_ready",
            "udp_discovery",
            "op4_session_description",
        ] {
            log_ws_stage_ok("call", stage, &host, port, 12, Some("TLSv1.3"));
        }
        log_ws_close("call", &host, port, 44, 4014, 19);

        let err = tokio_tungstenite::tungstenite::Error::Http(Box::new(
            tokio_tungstenite::tungstenite::http::Response::builder()
                .status(401)
                .body(Some(b"SECRET_VOICE_TOKEN_ABC 203.0.113.77".to_vec()))
                .unwrap(),
        ));
        let category = sanitized_ws_error(&err);
        assert_eq!(category, "http:401");
        log_ws_stage_err("call", "tls_ws", &host, port, 5, &category);

        let rejection = ws_target("wss://evil.example/?token=SECRET_VOICE_TOKEN_ABC");
        assert!(rejection.is_err());

        let joined = captured.lock().unwrap().join("\n");
        for required in [
            "c-ams01-abcd.discord.media",
            "2096",
            "stage=\"dns\"",
            "stage=\"tcp\"",
            "stage=\"tls_ws\"",
            "stage=\"op8_hello\"",
            "stage=\"op2_ready\"",
            "stage=\"udp_discovery\"",
            "stage=\"op4_session_description\"",
            "stage=\"ws_close\"",
            "close_code=4014",
            "reason_len=19",
            "elapsed_ms=",
            "http:401",
        ] {
            assert!(joined.contains(required), "missing {required} in {joined}");
        }
        for forbidden in [
            "SECRET_VOICE_TOKEN_ABC",
            "SECRET_SESSION_XYZ",
            "987654321012345",
            "876543210987654",
            "765432109876543",
            "203.0.113.77",
            "?v=9",
            "token=",
        ] {
            assert!(
                !joined.contains(forbidden),
                "leaked sensitive string {forbidden} in {joined}"
            );
        }
    }

    #[test]
    fn ignored_commit_without_welcome_keeps_deadline_armed_during_stage_upgrade() {
        let mut dave = Dave::new(2, 9).unwrap();
        dave.start_unencrypted();
        let mut ready_announced = false;
        let mut deadline = Some(Instant::now() + RENEGOTIATION);

        // Initial unencrypted stage call settles and clears the negotiation deadline.
        assert!(update_negotiation_state(
            &dave,
            true,
            false,
            &mut ready_announced,
            &mut deadline,
        ));
        assert!(deadline.is_none());

        // Op 24 initiates v0 -> v1 upgrade: v0 media stays ready, but DAVE is no longer settled.
        dave.reinitialize().unwrap();
        assert!(dave.media_ready());
        assert!(!dave.settled());
        let armed = Instant::now() + RENEGOTIATION;
        deadline = Some(armed);

        // An ignored Op 29 commit arrives while PENDING with no Welcome after it.
        assert_eq!(dave.group_changed(29, &[0, 5, 1, 2, 3]), Ok(None));

        // Subsequent 20 ms ticks must keep the deadline armed so recovery triggers if no Welcome arrives.
        assert!(!update_negotiation_state(
            &dave,
            true,
            false,
            &mut ready_announced,
            &mut deadline,
        ));
        assert_eq!(deadline, Some(armed));
        assert!(!update_negotiation_state(
            &dave,
            true,
            false,
            &mut ready_announced,
            &mut deadline,
        ));
        assert_eq!(deadline, Some(armed));
    }

    #[test]
    fn unexecuted_transition_keeps_call_deadline_armed_until_executed() {
        let (_alice, mut dave) = Dave::test_established_pair(9);
        let mut ready_announced = false;
        let mut deadline = Some(Instant::now() + RENEGOTIATION);

        assert!(update_negotiation_state(
            &dave,
            true,
            false,
            &mut ready_announced,
            &mut deadline,
        ));
        assert!(deadline.is_none());

        // Preparing a transition arms the deadline; ticks must not wipe it while unexecuted.
        dave.prepare_protocol(5);
        assert!(dave.transitioning());
        assert!(!dave.settled());
        let armed = Instant::now() + RENEGOTIATION;
        deadline = Some(armed);
        assert!(!update_negotiation_state(
            &dave,
            true,
            false,
            &mut ready_announced,
            &mut deadline,
        ));
        assert_eq!(deadline, Some(armed));

        // Preparing 6 and executing only 6 retires both 5 and 6 and settles the deadline.
        dave.prepare_protocol(6);
        assert_eq!(dave.execute(6), Ok(true));
        assert!(!dave.transitioning() && dave.settled());
        assert!(update_negotiation_state(
            &dave,
            true,
            false,
            &mut ready_announced,
            &mut deadline,
        ));
        assert!(deadline.is_none());
    }

    #[test]
    fn healthy_call_never_hits_dave_deadline_after_reinit_quick_peer_or_zero_transition() {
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
            let mut ready_announced = false;
            let mut deadline = Some(now + NEGOTIATION);
            assert!(!update_negotiation_state(
                &dave,
                true,
                false,
                &mut ready_announced,
                &mut deadline,
            ));
            assert!(deadline.is_none());

            // Op 24 (epoch: 1) reinitializes and arms RENEGOTIATION while alone.
            dave.reinitialize().unwrap();
            deadline = Some(now + RENEGOTIATION);

            // Next 20 ms tick re-enters sole-member waiting before updating negotiation state.
            now += Duration::from_millis(20);
            assert!(now >= secured_at + PEER_GRACE && dave.should_wait_for_peer());
            dave.enter_sole_member_waiting().unwrap();
            assert!(!update_negotiation_state(
                &dave,
                true,
                false,
                &mut ready_announced,
                &mut deadline,
            ));

            // More than 30 simulated seconds pass: healthy lone call must never time out.
            now += Duration::from_secs(35);
            assert!(
                !deadline.is_some_and(|d| now >= d),
                "Op 24 epoch 1 while alone must not leave DAVE deadline armed"
            );
        }

        // 2. Peer joins (Op 11) and leaves (Op 13) inside one tick while alone.
        {
            let mut dave = Dave::new(1, 9).unwrap();
            dave.session
                .set_external_sender(&Dave::test_external_sender())
                .unwrap();
            let secured_at = Instant::now();
            let mut now = secured_at + PEER_GRACE + Duration::from_millis(20);
            dave.enter_sole_member_waiting().unwrap();
            let mut ready_announced = false;
            let mut deadline = Some(now + NEGOTIATION);
            update_negotiation_state(&dave, true, false, &mut ready_announced, &mut deadline);
            assert!(deadline.is_none());

            // Op 11 [2] then Op 13 (2) within the same 20 ms tick.
            assert!(dave.connect(&[2]).unwrap());
            deadline = Some(now + NEGOTIATION);
            assert!(dave.disconnect(2).unwrap());

            now += Duration::from_millis(20);
            assert!(now >= secured_at + PEER_GRACE && dave.should_wait_for_peer());
            dave.enter_sole_member_waiting().unwrap();
            update_negotiation_state(&dave, true, false, &mut ready_announced, &mut deadline);

            now += Duration::from_secs(35);
            assert!(
                !deadline.is_some_and(|d| now >= d),
                "join and leave within one tick while alone must not leave DAVE deadline armed"
            );
        }

        // 3. Op 21 with non-zero id followed by Op 21 id 0 inside one tick on an established call.
        {
            let (mut dave, _peer) = Dave::test_established_pair(9);
            let mut now = Instant::now();
            let mut ready_announced = false;
            let mut deadline = Some(now + NEGOTIATION);
            assert!(update_negotiation_state(
                &dave,
                true,
                false,
                &mut ready_announced,
                &mut deadline,
            ));
            assert!(deadline.is_none());

            // Op 21 id 5 arms deadline, then Op 21 id 0 executes before the next tick.
            dave.prepare_protocol(5);
            deadline.get_or_insert_with(|| now + RENEGOTIATION);
            dave.prepare_protocol(0);
            assert!(dave.session.is_ready());
            assert_eq!(dave.execute(0), Ok(true));
            assert!(dave.settled());

            now += Duration::from_millis(20);
            assert!(
                !update_negotiation_state(
                    &dave,
                    true,
                    false,
                    &mut ready_announced,
                    &mut deadline,
                ),
                "already-announced privacy code must not re-emit"
            );

            now += Duration::from_secs(35);
            assert!(
                !deadline.is_some_and(|d| now >= d),
                "Op 21 id 5 followed by Op 21 id 0 within one tick must not leave DAVE deadline armed"
            );

            // While Resume is under way, the deadline must stay armed even though DAVE is settled.
            let resume_deadline = now + RENEGOTIATION;
            deadline = Some(resume_deadline);
            assert!(!update_negotiation_state(
                &dave,
                true,
                true,
                &mut ready_announced,
                &mut deadline,
            ));
            assert_eq!(deadline, Some(resume_deadline));
        }
    }

    #[test]
    fn call_recoveries_still_hit_deadline_after_30s() {
        // Recovery 1: ignored commit with no Welcome after it.
        {
            let mut dave = Dave::new(2, 9).unwrap();
            dave.start_unencrypted();
            let mut now = Instant::now();
            let mut ready_announced = false;
            let mut deadline = Some(now + RENEGOTIATION);
            update_negotiation_state(&dave, true, false, &mut ready_announced, &mut deadline);
            dave.reinitialize().unwrap();
            deadline = Some(now + RENEGOTIATION);
            assert_eq!(dave.group_changed(29, &[0, 5, 1, 2, 3]), Ok(None));

            now += Duration::from_millis(20);
            update_negotiation_state(&dave, true, false, &mut ready_announced, &mut deadline);
            now += Duration::from_secs(35);
            assert!(
                deadline.is_some_and(|d| now >= d),
                "ignored commit with no Welcome must still expire the recovery deadline"
            );
        }

        // Recovery 2: prepared transition that never executes.
        {
            let (mut dave, _peer) = Dave::test_established_pair(9);
            let mut now = Instant::now();
            let mut ready_announced = false;
            let mut deadline = Some(now + RENEGOTIATION);
            update_negotiation_state(&dave, true, false, &mut ready_announced, &mut deadline);
            dave.prepare_protocol(5);
            deadline = Some(now + RENEGOTIATION);

            now += Duration::from_millis(20);
            update_negotiation_state(&dave, true, false, &mut ready_announced, &mut deadline);
            now += Duration::from_secs(35);
            assert!(
                deadline.is_some_and(|d| now >= d),
                "prepared transition that never executes must still expire the recovery deadline"
            );
        }
    }

    #[test]
    fn rejoin_resets_playout_roster_preserves_mix_and_ignores_stale_session_drop() {
        let shared = Shared::default();
        let playout = Arc::clone(&shared.playout);
        let rtc_stats = Arc::clone(&shared.rtc_stats);
        let (mut reader, _) = playout.open_reader();

        // Watched stream audio on the shared playout must survive a voice rejoin.
        let stream_gen = playout.begin_stream_session(99);
        assert!(playout.announce_stream_for(stream_gen, 99, 9901, 1.0));
        // Saved user mixes: user 10 at 25% volume, user 11 locally muted.
        playout.set_user_mix(10, 0.25, false);
        playout.set_user_mix(11, 1.0, true);

        // Session 1 starts and announces user 10 on SSRC 1001.
        let guard1 = SessionGuard::enter(Arc::clone(&playout), Arc::clone(&rtc_stats));
        let gen1 = guard1.generation();
        assert_eq!(playout.announce_for(gen1, 10, 1001), Ok(true));
        let mut half = [0.0f32; 960];
        let _ = reader.pull_10ms(&mut half, true);

        // Session 2 starts (voice server change / rejoin) BEFORE Session 1 finishes dropping.
        let guard2 = SessionGuard::enter(Arc::clone(&playout), Arc::clone(&rtc_stats));
        let gen2 = guard2.generation();
        rtc_stats.update(|snap| snap.connected = true);

        // The new server assigns SSRC 1001 to user 20 (previously user 10's SSRC) and new SSRCs to 10 and 11.
        assert_eq!(
            playout.announce_for(gen2, 20, 1001),
            Ok(true),
            "rejoin must clear old SSRC roster so new server can reuse SSRC 1001"
        );
        assert_eq!(playout.announce_for(gen2, 10, 2002), Ok(true));
        assert_eq!(playout.announce_for(gen2, 11, 2003), Ok(true));

        // Late roster mutations from old Session 1 while winding down must be refused.
        assert_eq!(playout.announce_for(gen1, 10, 1001), Ok(false));
        assert_eq!(playout.announce_for(gen1, 10, 3003), Ok(false));
        assert!(!playout.remove_for(gen1, 20));
        assert!(!playout.clear_for(gen1));

        // Now old Session 1 finishes winding down and drops its guard.
        drop(guard1);

        // Session 2's state must remain intact: roster, rtc_stats, and audio playout.
        assert_eq!(playout.user_for_ssrc(1001), Some(20));
        assert_eq!(playout.user_for_ssrc(2002), Some(10));
        assert_eq!(playout.user_for_ssrc(2003), Some(11));
        assert_eq!(playout.user_for_ssrc(3003), None);
        assert!(
            rtc_stats.snapshot(Vec::new()).connected,
            "stale session guard must not wipe new session rtc_stats"
        );

        // Encode 6 continuous frames of a tone and send on user 11 (muted) -> output stays silent.
        let mut enc = Encoder::new(48_000, Channels::Mono, Application::Voip).unwrap();
        let pkts: Vec<Vec<u8>> = (0..6)
            .map(|k| {
                let pcm: Frame =
                    std::array::from_fn(|i| ((k * 960 + i) as f32 * 0.05).sin() * 0.4);
                let mut out = [0u8; 1275];
                let len = enc.encode_float(&pcm, &mut out).unwrap();
                out[..len].to_vec()
            })
            .collect();
        for (seq, pkt) in pkts.iter().enumerate() {
            assert!(playout.push_packet_for(gen2, 2003, seq as u16, seq as u32 * 960, pkt));
        }
        for _ in 0..6 {
            let _ = reader.pull_10ms(&mut half, true);
            assert!(
                half.iter().all(|&s| s == 0.0),
                "muted user 11 must remain muted after rejoin"
            );
        }

        // Send the same tone on user 10 (25% volume) vs user 20 (100% volume): user 10 must be quieter.
        let rms = |buf: &[f32]| (buf.iter().map(|s| s * s).sum::<f32>() / buf.len() as f32).sqrt();
        for (seq, pkt) in pkts.iter().enumerate() {
            assert!(playout.push_packet_for(gen2, 2002, seq as u16, seq as u32 * 960, pkt));
        }
        let mut rms_10 = 0.0f32;
        for _ in 0..6 {
            if reader.pull_10ms(&mut half, true) {
                rms_10 = rms_10.max(rms(&half));
            }
        }
        assert!(rms_10 > 0.01 && rms_10 < 0.15, "user 10 volume 0.25 rms={rms_10}");

        // Flush user 10's buffered audio then test user 20 at unity volume.
        assert!(playout.clear_for(gen2));
        for (seq, pkt) in pkts.iter().enumerate() {
            assert!(playout.push_packet_for(gen2, 1001, seq as u16, seq as u32 * 960, pkt));
        }
        let mut rms_20 = 0.0f32;
        for _ in 0..6 {
            if reader.pull_10ms(&mut half, true) {
                rms_20 = rms_20.max(rms(&half));
            }
        }
        assert!(
            rms_20 > rms_10 * 2.5,
            "user 20 at unity ({rms_20}) must be much louder than user 10 at 0.25 ({rms_10})"
        );

        // Watched stream 99 audio must have survived both Session 2's rejoin reset and Session 1's drop.
        assert!(playout.clear_for(gen2));
        for (seq, pkt) in pkts.iter().enumerate() {
            assert!(playout.push_stream_packet_for(
                stream_gen,
                99,
                9901,
                seq as u16,
                seq as u32 * 960,
                pkt
            ));
        }
        let mut rms_stream = 0.0f32;
        for _ in 0..20 {
            if reader.pull_10ms(&mut half, true) {
                rms_stream = rms_stream.max(rms(&half));
            }
        }
        assert!(
            rms_stream > 0.05,
            "watched stream audio must survive voice rejoin (rms={rms_stream})"
        );
        assert_eq!(
            playout.stats_snapshot().stream_speakers.len(),
            1,
            "watched stream speaker slot must survive voice rejoin"
        );

        // Dropping the active session's guard cleans up voice state while leaving watched stream audio intact.
        drop(guard2);
        assert_eq!(playout.user_for_ssrc(1001), None);
        assert!(!rtc_stats.snapshot(Vec::new()).connected);
        for (seq, pkt) in pkts.iter().enumerate() {
            assert!(playout.push_stream_packet_for(
                stream_gen,
                99,
                9901,
                (seq + 10) as u16,
                (seq as u32 + 10) * 960,
                pkt
            ));
        }
        let mut rms_stream_after = 0.0f32;
        for _ in 0..20 {
            if reader.pull_10ms(&mut half, true) {
                rms_stream_after = rms_stream_after.max(rms(&half));
            }
        }
        assert!(
            rms_stream_after > 0.05,
            "watched stream audio must survive voice session drop (rms={rms_stream_after})"
        );
        assert_eq!(playout.stats_snapshot().stream_speakers.len(), 1);
    }

    #[test]
    fn receive_drop_diagnostics_log_at_info_rate_limited_without_identifiers() {
        struct InfoCapture(Arc<Mutex<Vec<String>>>);
        impl tracing::Subscriber for InfoCapture {
            fn enabled(&self, meta: &tracing::Metadata<'_>) -> bool {
                *meta.level() == tracing::Level::INFO
            }
            fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
            fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
            fn event(&self, event: &tracing::Event<'_>) {
                if *event.metadata().level() != tracing::Level::INFO {
                    return;
                }
                struct Visitor(String);
                impl tracing::field::Visit for Visitor {
                    fn record_debug(
                        &mut self,
                        field: &tracing::field::Field,
                        value: &dyn std::fmt::Debug,
                    ) {
                        use std::fmt::Write;
                        let _ = write!(self.0, "{}={:?} ", field.name(), value);
                    }
                }
                let mut visitor = Visitor(String::new());
                event.record(&mut visitor);
                self.0.lock().unwrap().push(visitor.0);
            }
            fn enter(&self, _: &tracing::span::Id) {}
            fn exit(&self, _: &tracing::span::Id) {}
        }

        let captured = Arc::new(Mutex::new(Vec::new()));
        let _guard = tracing::subscriber::set_default(InfoCapture(Arc::clone(&captured)));

        let t0 = Instant::now();
        let mut diag = ReceiveDropDiag::new(t0);

        // Nothing dropped -> never logs even after 10 s.
        assert!(!diag.maybe_log(t0 + Duration::from_secs(10), 4, 3, 3));
        assert!(captured.lock().unwrap().is_empty());

        // Record drops with distinctive SSRC values that must never appear in logs.
        diag.record_unknown_ssrc(777_888_999);
        diag.record_unknown_ssrc(777_888_999);
        diag.record_unknown_ssrc(666_555_444);
        diag.record_not_dave_member();
        diag.record_decrypt_failure(DecryptFailure::NoDecryptor);
        diag.record_decrypt_failure(DecryptFailure::UnencryptedFrame);
        diag.record_decrypt_failure(DecryptFailure::NoValidCryptor);
        diag.record_decrypt_failure(DecryptFailure::NoValidCryptor);

        // Before 10 s -> rate-limited, no log yet.
        assert!(!diag.maybe_log(t0 + Duration::from_secs(9), 4, 2, 1));
        assert!(captured.lock().unwrap().is_empty());

        // At 10 s -> emits one INFO line with all counts.
        assert!(diag.maybe_log(t0 + Duration::from_secs(10), 4, 2, 1));
        assert_eq!(captured.lock().unwrap().len(), 1);

        // Within the next 10 s -> suppressed even if new drops arrive.
        diag.record_unknown_ssrc(555_444_333);
        assert!(!diag.maybe_log(t0 + Duration::from_secs(19), 4, 2, 1));
        assert_eq!(captured.lock().unwrap().len(), 1);

        // At 20 s -> new drop causes a second INFO line.
        assert!(diag.maybe_log(t0 + Duration::from_secs(20), 4, 2, 1));
        assert_eq!(captured.lock().unwrap().len(), 2);

        // At 30 s with no new drops -> suppressed even when call_users changes.
        assert!(!diag.maybe_log(t0 + Duration::from_secs(30), 3, 2, 1));
        assert_eq!(captured.lock().unwrap().len(), 2);

        let lines = captured.lock().unwrap();
        let first = &lines[0];
        for expected in [
            "unknown_ssrc=3",
            "unknown_ssrc_distinct=2",
            "not_dave_member=1",
            "decrypt_no_decryptor=1",
            "decrypt_unencrypted=1",
            "decrypt_no_cryptor=2",
            "call_users=4",
            "known_ssrcs=2",
            "decryptors=1",
        ] {
            assert!(first.contains(expected), "missing {expected} in {first}");
        }
        for forbidden in ["777888999", "666555444", "555444333"] {
            assert!(
                !lines.iter().any(|l| l.contains(forbidden)),
                "leaked SSRC {forbidden} in {lines:?}"
            );
        }
    }

    fn test_h264_keyframe(bytes: usize) -> EncodedFrame {
        let mut data = vec![0u8, 0, 0, 1, 0x65];
        data.resize(bytes.max(16), 0x5a);
        EncodedFrame {
            data,
            keyframe: true,
            timestamp: 90_000,
            codec: dc_media::VideoCodec::H264,
        }
    }

    fn test_h264_delta(timestamp: u32) -> EncodedFrame {
        EncodedFrame {
            data: vec![0, 0, 0, 1, 0x41, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x11, 0x22, 0x33, 0x44, 0x55],
            keyframe: false,
            timestamp,
            codec: dc_media::VideoCodec::H264,
        }
    }

    #[test]
    fn call_stage_upgrade_sequences_a_to_d_require_encryption() {
        let now = Instant::now();
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        let session_gen = playout.begin_session();

        // Sequence A: Op 21 (v1, id=5) -> Op 22 (5) before MLS group is ready.
        {
            let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
            dave.start_unencrypted();
            let mut stage_switch = CallStageSwitch::default();
            stage_switch.note_unencrypted(&dave);
            let mut ready_announced = true;
            let mut deadline = None;
            let mut video_sender = None;
            let (_tx, mut camera_frames) = mpsc::channel(4);
            let mut camera_sent_keyframe = true;
            let (_cap_tx, capture) = std_mpsc::channel();
            let mut remote_speaking = activity::RemoteSpeaking::default();
            let mut receivers = Receivers::default();
            let mut decoders = Decoders::new(VideoHub::new(), |_| VideoSource::Camera);
            let mut secure = true;
            let mut was_secure = true;

            let mut media = CallSwitchMedia {
                video_sender: &mut video_sender,
                camera_frames: &mut camera_frames,
                camera_sent_keyframe: &mut camera_sent_keyframe,
                capture: &capture,
                playout: &playout,
                session_gen,
                remote_speaking: &mut remote_speaking,
                receivers: &mut receivers,
                decoders: &mut decoders,
                secure: &mut secure,
                was_secure: &mut was_secure,
                transport_ready: true,
            };
            let prep = apply_call_prepare_transition(
                &mut stage_switch,
                &mut dave,
                5,
                CallTransitionState {
                    resuming: false,
                    ready_announced: &mut ready_announced,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert!(prep.send_ready);
            assert!(!prep.force_keyframe, "prepare before switch must not force a premature keyframe");
            assert!(deadline.is_some());

            let exec = apply_call_execute_transition(
                &mut stage_switch,
                &mut dave,
                5,
                CallTransitionState {
                    resuming: false,
                    ready_announced: &mut ready_announced,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert!(!exec.force_keyframe, "switch while MLS unready must not force a premature keyframe");
            assert!(!secure && !was_secure);
            assert_eq!(dave.protocol(), 1, "call Sequence A must set protocol to 1");
            assert!(!dave.media_ready() && !dave.media_secure());
            assert!(
                deadline.is_some(),
                "call Sequence A must keep recovery deadline armed"
            );
            update_negotiation_state(&dave, true, false, &mut ready_announced, &mut deadline);
            assert!(
                deadline.is_some(),
                "call Sequence A must not clear deadline on tick while group is unready"
            );
        }

        // Sequence B: Op 21 (v1, id=0) while alone in a Stage v0 call.
        {
            let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
            dave.start_unencrypted();
            dave.session
                .set_external_sender(&Dave::test_external_sender())
                .unwrap();
            let mut stage_switch = CallStageSwitch::default();
            stage_switch.note_unencrypted(&dave);
            let mut ready_announced = true;
            let mut deadline = Some(now + RENEGOTIATION);
            let mut video_sender = None;
            let (_tx, mut camera_frames) = mpsc::channel(4);
            let mut camera_sent_keyframe = true;
            let (_cap_tx, capture) = std_mpsc::channel();
            let mut remote_speaking = activity::RemoteSpeaking::default();
            let mut receivers = Receivers::default();
            let mut decoders = Decoders::new(VideoHub::new(), |_| VideoSource::Camera);
            let mut secure = true;
            let mut was_secure = true;

            let mut media = CallSwitchMedia {
                video_sender: &mut video_sender,
                camera_frames: &mut camera_frames,
                camera_sent_keyframe: &mut camera_sent_keyframe,
                capture: &capture,
                playout: &playout,
                session_gen,
                remote_speaking: &mut remote_speaking,
                receivers: &mut receivers,
                decoders: &mut decoders,
                secure: &mut secure,
                was_secure: &mut was_secure,
                transport_ready: true,
            };
            apply_call_prepare_transition(
                &mut stage_switch,
                &mut dave,
                0,
                CallTransitionState {
                    resuming: false,
                    ready_announced: &mut ready_announced,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert_eq!(dave.protocol(), 1, "call Sequence B must set protocol to 1");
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
            let mut stage_switch = CallStageSwitch::default();
            stage_switch.note_unencrypted(&dave);
            let mut ready_announced = true;
            let mut deadline = None;
            let mut video_sender = None;
            let (_tx, mut camera_frames) = mpsc::channel(4);
            let mut camera_sent_keyframe = true;
            let (_cap_tx, capture) = std_mpsc::channel();
            let mut remote_speaking = activity::RemoteSpeaking::default();
            let mut receivers = Receivers::default();
            let mut decoders = Decoders::new(VideoHub::new(), |_| VideoSource::Camera);
            let mut secure = true;
            let mut was_secure = true;

            let mut media = CallSwitchMedia {
                video_sender: &mut video_sender,
                camera_frames: &mut camera_frames,
                camera_sent_keyframe: &mut camera_sent_keyframe,
                capture: &capture,
                playout: &playout,
                session_gen,
                remote_speaking: &mut remote_speaking,
                receivers: &mut receivers,
                decoders: &mut decoders,
                secure: &mut secure,
                was_secure: &mut was_secure,
                transport_ready: true,
            };
            apply_call_prepare_transition(
                &mut stage_switch,
                &mut dave,
                0,
                CallTransitionState {
                    resuming: false,
                    ready_announced: &mut ready_announced,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert_eq!(dave.protocol(), 1, "call Sequence C must set protocol to 1");
            assert!(!dave.unencrypted());
            assert!(!dave.media_ready() && !dave.media_secure());
            assert!(deadline.is_some(), "call Sequence C must arm recovery deadline");
            update_negotiation_state(&dave, true, false, &mut ready_announced, &mut deadline);
            assert!(deadline.is_some());
        }

        // Sequence D: Op 21 (v1, id=5), then MLS Welcome (id=6), then Op 22 (5).
        {
            let (mut dave, _peer) = Dave::test_established_pair_for_stage_sequence_d(9);
            let mut stage_switch = CallStageSwitch::default();
            stage_switch.note_unencrypted(&dave);
            let mut ready_announced = false;
            let mut deadline = Some(now + RENEGOTIATION);
            let mut video_sender = None;
            let (_tx, mut camera_frames) = mpsc::channel(4);
            let mut camera_sent_keyframe = true;
            let (_cap_tx, capture) = std_mpsc::channel();
            let mut remote_speaking = activity::RemoteSpeaking::default();
            let mut receivers = Receivers::default();
            let mut decoders = Decoders::new(VideoHub::new(), |_| VideoSource::Camera);
            let mut secure = true;
            let mut was_secure = true;

            let mut media = CallSwitchMedia {
                video_sender: &mut video_sender,
                camera_frames: &mut camera_frames,
                camera_sent_keyframe: &mut camera_sent_keyframe,
                capture: &capture,
                playout: &playout,
                session_gen,
                remote_speaking: &mut remote_speaking,
                receivers: &mut receivers,
                decoders: &mut decoders,
                secure: &mut secure,
                was_secure: &mut was_secure,
                transport_ready: true,
            };
            apply_call_execute_transition(
                &mut stage_switch,
                &mut dave,
                5,
                CallTransitionState {
                    resuming: false,
                    ready_announced: &mut ready_announced,
                    deadline: &mut deadline,
                    now,
                },
                &mut media,
            )
            .unwrap();
            assert_eq!(dave.protocol(), 1, "call Sequence D must set protocol to 1");
            assert!(!dave.unencrypted());
            assert!(dave.transitioning() && !dave.media_secure());
            assert!(deadline.is_some(), "call Sequence D must keep deadline until 6 executes");
        }
    }

    #[test]
    fn call_stage_upgrade_clears_waiting_video_rtx_history_inbound_video_and_mic_queue_once() {
        let now = Instant::now();
        let is_pli = |(header, _): &([u8; 8], Vec<u8>)| header[1] == 206 && header[0] & 31 == 1;
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        let session_gen = playout.begin_session();
        let (mut dave, _peer) = Dave::test_stage_upgrade_prepared_pair(9, 7);
        let mut stage_switch = CallStageSwitch::default();
        stage_switch.note_unencrypted(&dave);

        // Media was sent unencrypted before the upgrade completed.
        let mut v0 = Dave::new(2, 9).unwrap().with_stage(true);
        v0.start_unencrypted();
        let mut sender = VideoSender::new(100, 101, 150_000, 500_000, 2_500_000);
        let keyframe = test_h264_keyframe(12_000);
        assert_eq!(sender.offer(&keyframe, &mut v0, now), Ok(true));

        let mut transport = Transport::new(Mode::Aes256GcmRtpSize, &[7u8; 32]);
        let mut sent_before = Vec::new();
        sender
            .flush(now, &mut transport, |pkt| {
                sent_before.push(pkt.to_vec());
                Ok(())
            })
            .unwrap();
        assert!(!sent_before.is_empty(), "need packets in RTX history");
        let first_seq = u16::from_be_bytes([sent_before[0][2], sent_before[0][3]]);

        let mut frame2 = test_h264_keyframe(12_000);
        frame2.timestamp = 93_000;
        assert_eq!(sender.offer(&frame2, &mut v0, now), Ok(true));
        assert!(!sender.idle(), "need waiting unencrypted packets in pacer");

        let mut video_sender = Some(sender);
        let (cam_tx, mut camera_frames) = mpsc::channel(4);
        cam_tx.try_send(test_h264_keyframe(64)).unwrap();
        let mut camera_sent_keyframe = true;
        let (cap_tx, capture) = std_mpsc::channel();
        cap_tx
            .send(Captured {
                frame: [0.25f32; rtp::FRAME_SAMPLES as usize],
                open: true,
            })
            .unwrap();
        let mut remote_speaking = activity::RemoteSpeaking::default();
        // Inbound camera video: buffered unencrypted RTP + active decoder slot.
        let hub = VideoHub::new();
        hub.set_sink(Some(Arc::new(|_| {})));
        let mut receivers = Receivers::default();
        receivers.announce(1, 300, 301).unwrap();
        receivers.push(
            rtp::Rtp {
                payload_type: rtp::H264_PAYLOAD_TYPE,
                marker: true,
                ssrc: 300,
                sequence: 1,
                timestamp: 3000,
                transport_sequence: None,
                payload: vec![0x65, 0x88, 0x99],
            },
            now,
        );
        let mut decoders = Decoders::new(hub, |_| VideoSource::Camera);
        let _ = decoders.offer(1, VideoCodec::H264, vec![0, 0, 0, 1, 0x65, 0x88], 3000, now);
        assert_eq!(decoders.active_slots(), 1);

        let mut ready_announced = false;
        let mut deadline = Some(now + RENEGOTIATION);
        let mut secure = false;
        let mut was_secure = false;

        let mut media = CallSwitchMedia {
            video_sender: &mut video_sender,
            camera_frames: &mut camera_frames,
            camera_sent_keyframe: &mut camera_sent_keyframe,
            capture: &capture,
            playout: &playout,
            session_gen,
            remote_speaking: &mut remote_speaking,
            receivers: &mut receivers,
            decoders: &mut decoders,
            secure: &mut secure,
            was_secure: &mut was_secure,
            transport_ready: true,
        };
        let effect = apply_call_execute_transition(
            &mut stage_switch,
            &mut dave,
            7,
            CallTransitionState {
                resuming: false,
                ready_announced: &mut ready_announced,
                deadline: &mut deadline,
                now,
            },
            &mut media,
        )
        .unwrap();
        assert_eq!(dave.protocol(), 1);
        assert!(effect.force_keyframe, "switch must force a fresh keyframe");
        assert!(effect.send_pli, "switch must request inbound keyframes immediately");
        assert!(!camera_sent_keyframe, "next camera picture must be a keyframe");
        assert!(camera_frames.try_recv().is_err(), "stale pre-switch camera frames must be drained");
        assert!(capture.try_recv().is_err(), "queued pre-switch microphone frames must be drained");
        assert_eq!(decoders.active_slots(), 0, "switch must drop inbound camera decoders");
        assert_eq!(receive::hand_over(&mut receivers, &mut decoders, &mut dave, now), 0);
        assert_eq!(
            receivers.tally().dave_failures,
            0,
            "buffered pre-switch unencrypted RTP must not arm decrypt_held"
        );
        assert!(
            receivers.feedback(7, now).iter().any(is_pli),
            "inbound camera must emit PLI immediately after switch"
        );

        // Calling finish a second time after switching must be a no-op (happens at most once).
        let mut second_media = CallSwitchMedia {
            video_sender: &mut video_sender,
            camera_frames: &mut camera_frames,
            camera_sent_keyframe: &mut camera_sent_keyframe,
            capture: &capture,
            playout: &playout,
            session_gen,
            remote_speaking: &mut remote_speaking,
            receivers: &mut receivers,
            decoders: &mut decoders,
            secure: &mut secure,
            was_secure: &mut was_secure,
            transport_ready: true,
        };
        assert!(!stage_switch.finish(&dave, &mut second_media));

        let sender = video_sender.as_mut().unwrap();
        assert!(sender.idle(), "waiting unencrypted pacer packets must be thrown away");

        let packets_before = sender.stats_snapshot().packets_sent;
        let after = now + Duration::from_secs(1);
        let feedback = rtp::Feedback {
            nacks: vec![first_seq],
            ..rtp::Feedback::default()
        };
        assert!(
            sender.feedback_resolved(&feedback, &[], after),
            "NACK for cleared history must request a fresh keyframe instead of resending plaintext"
        );
        let mut sent_after = Vec::new();
        sender
            .flush(after, &mut transport, |pkt| {
                sent_after.push(pkt.to_vec());
                Ok(())
            })
            .unwrap();
        assert_eq!(
            sender.stats_snapshot().packets_sent,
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
    fn call_stage_switch_drops_pre_switch_audio_still_waiting_in_playout_ingress() {
        // Unencrypted packets already queued in playout.ingress.packets before the RT
        // callback drains them must not play out after the v0 -> v1 switch executes.
        let now = Instant::now();
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        let (mut reader, _) = playout.open_reader();
        let session_gen = playout.begin_session();
        assert_eq!(playout.announce_for(session_gen, 1, 1001), Ok(true));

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
        for (i, p) in pkts.iter().enumerate() {
            assert!(playout.push_packet_for(session_gen, 1001, i as u16, i as u32 * 960, p));
        }

        let (mut dave, _peer) = Dave::test_stage_upgrade_prepared_pair(9, 7);
        let mut stage_switch = CallStageSwitch::default();
        stage_switch.note_unencrypted(&dave);
        let mut ready_announced = false;
        let mut deadline = Some(now + RENEGOTIATION);
        let mut video_sender = None;
        let (_tx, mut camera_frames) = mpsc::channel(4);
        let mut camera_sent_keyframe = true;
        let (_cap_tx, capture) = std_mpsc::channel();
        let mut remote_speaking = activity::RemoteSpeaking::default();
        let mut receivers = Receivers::default();
        let mut decoders = Decoders::new(VideoHub::new(), |_| VideoSource::Camera);
        let mut secure = false;
        let mut was_secure = false;
        let mut media = CallSwitchMedia {
            video_sender: &mut video_sender,
            camera_frames: &mut camera_frames,
            camera_sent_keyframe: &mut camera_sent_keyframe,
            capture: &capture,
            playout: &playout,
            session_gen,
            remote_speaking: &mut remote_speaking,
            receivers: &mut receivers,
            decoders: &mut decoders,
            secure: &mut secure,
            was_secure: &mut was_secure,
            transport_ready: true,
        };
        apply_call_execute_transition(
            &mut stage_switch,
            &mut dave,
            7,
            CallTransitionState {
                resuming: false,
                ready_announced: &mut ready_announced,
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
            "pre-switch unencrypted audio queued in playout ingress must not play after v1 switch (rms={max_rms})"
        );
    }

    #[test]
    fn normal_v1_call_joins_and_leaves_match_d75e1891_keyframes_and_dropped_pictures() {
        // An ordinary v1 call (protocol 1 from start) over 3 joins and 2 leaves must
        // behave identically to d75e1891: 0 forced keyframes and 0 dropped pictures on fast
        // Op 11/13 + Op 27 + Op 29 + Op 22 transitions (and Op 21/Op 22).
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
        assert_eq!(alice.protocol(), 1);

        let now = Instant::now();
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        let session_gen = playout.begin_session();
        let mut stage_switch = CallStageSwitch::default();
        let mut sender = VideoSender::new(100, 101, 150_000, 500_000, 2_500_000);
        assert_eq!(sender.offer(&test_h264_keyframe(12_000), &mut alice, now), Ok(true));
        let mut video_sender = Some(sender);
        let (cam_tx, mut camera_frames) = mpsc::channel(4);
        cam_tx.try_send(test_h264_delta(93_000)).unwrap();
        let mut camera_sent_keyframe = true;
        let (_cap_tx, capture) = std_mpsc::channel();
        let mut remote_speaking = activity::RemoteSpeaking::default();
        let mut receivers = Receivers::default();
        let mut decoders = Decoders::new(VideoHub::new(), |_| VideoSource::Camera);
        let mut secure = true;
        let mut was_secure = true;
        let mut ready_announced = true;
        let mut deadline = None;

        let mut forced_keyframes = 0usize;
        let mut dropped_pictures = 0usize;
        let mut ts = 96_000u32;

        // 3 joins (users 3, 4, 5) and 2 leaves (users 3, 4) — 5 real MLS commits + Op 22 executes.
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
                let mut media = CallSwitchMedia {
                    video_sender: &mut video_sender,
                    camera_frames: &mut camera_frames,
                    camera_sent_keyframe: &mut camera_sent_keyframe,
                    capture: &capture,
                    playout: &playout,
                    session_gen,
                    remote_speaking: &mut remote_speaking,
                    receivers: &mut receivers,
                    decoders: &mut decoders,
                    secure: &mut secure,
                    was_secure: &mut was_secure,
                    transport_ready: true,
                };
                if stage_switch.finish(&alice, &mut media) && *media.secure {
                    forced_keyframes += 1;
                }
            }
            // Fast transition (<20 ms tick): tick-cached `secure` stays true, so a frame arriving
            // between Op 29 and Op 22 is NOT dropped and forces 0 keyframes (exact d75e1891).
            let delta = test_h264_delta(ts);
            ts += 3_000;
            if !secure || (!camera_sent_keyframe && !delta.keyframe) {
                dropped_pictures += 1;
                forced_keyframes += 1;
            } else {
                assert_eq!(
                    video_sender.as_mut().unwrap().offer(&delta, &mut alice, now),
                    Ok(true)
                );
            }
            {
                let mut media = CallSwitchMedia {
                    video_sender: &mut video_sender,
                    camera_frames: &mut camera_frames,
                    camera_sent_keyframe: &mut camera_sent_keyframe,
                    capture: &capture,
                    playout: &playout,
                    session_gen,
                    remote_speaking: &mut remote_speaking,
                    receivers: &mut receivers,
                    decoders: &mut decoders,
                    secure: &mut secure,
                    was_secure: &mut was_secure,
                    transport_ready: true,
                };
                let exec = apply_call_execute_transition(
                    &mut stage_switch,
                    &mut alice,
                    tid,
                    CallTransitionState {
                        resuming: false,
                        ready_announced: &mut ready_announced,
                        deadline: &mut deadline,
                        now,
                    },
                    &mut media,
                )
                .unwrap();
                if exec.force_keyframe {
                    forced_keyframes += 1;
                }
            }
        }
        assert_eq!(forced_keyframes, 0, "normal v1 call matches d75e1891: 0 forced keyframes");
        assert_eq!(dropped_pictures, 0, "normal v1 call matches d75e1891: 0 dropped pictures");
        assert!(camera_sent_keyframe);
        assert!(camera_frames.try_recv().is_ok(), "normal v1 call must not drain camera_frames");
    }

    #[test]
    fn lone_stage_v0_call_upgraded_via_op24_stays_connected_past_30s() {
        // Lone user in Stage v0 receiving Op 24 (epoch 1, v1) switches to v1, enters
        // sole-member waiting on tick, and clears deadline instead of dropping after 30 s.
        let mut now = Instant::now();
        let secured_at = now;
        let playout = CallPlayout::new(Arc::new(AtomicU32::new(0)));
        let session_gen = playout.begin_session();
        let mut dave = Dave::new(1, 9).unwrap().with_stage(true);
        dave.start_unencrypted();
        dave.session
            .set_external_sender(&Dave::test_external_sender())
            .unwrap();
        let mut stage_switch = CallStageSwitch::default();
        stage_switch.note_unencrypted(&dave);
        let mut ready_announced = true;
        let mut deadline = None;
        let mut video_sender = None;
        let (_tx, mut camera_frames) = mpsc::channel(4);
        let mut camera_sent_keyframe = true;
        let (_cap_tx, capture) = std_mpsc::channel();
        let mut remote_speaking = activity::RemoteSpeaking::default();
        let mut receivers = Receivers::default();
        let mut decoders = Decoders::new(VideoHub::new(), |_| VideoSource::Camera);
        let mut secure = true;
        let mut was_secure = true;

        let mut media = CallSwitchMedia {
            video_sender: &mut video_sender,
            camera_frames: &mut camera_frames,
            camera_sent_keyframe: &mut camera_sent_keyframe,
            capture: &capture,
            playout: &playout,
            session_gen,
            remote_speaking: &mut remote_speaking,
            receivers: &mut receivers,
            decoders: &mut decoders,
            secure: &mut secure,
            was_secure: &mut was_secure,
            transport_ready: true,
        };
        assert!(apply_call_prepare_epoch(&mut stage_switch, &mut dave, &mut deadline, now, &mut media).unwrap());
        assert_eq!(dave.protocol(), 1);
        assert!(!dave.media_ready() && !dave.media_secure());

        now = secured_at + PEER_GRACE;
        assert!(dave.should_wait_for_peer());
        dave.enter_sole_member_waiting().unwrap();
        update_negotiation_state(&dave, true, false, &mut ready_announced, &mut deadline);
        assert!(dave.waiting);
        assert!(deadline.is_none());

        now += Duration::from_secs(35);
        assert!(
            !deadline.is_some_and(|d| now >= d),
            "lone Stage v0 call upgraded via Op 24 must not time out after 30 s"
        );
    }
}
