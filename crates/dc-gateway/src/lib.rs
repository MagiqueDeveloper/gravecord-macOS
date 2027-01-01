//! Gateway connection. Port of `GatewaySocket` in module 868: ETF over zstd-stream, QOS heartbeats, resume, backoff.
//! The reconnect shape follows Serein's `discord-gateway` (MIT/Apache-2.0); the protocol follows the pinned bundle.

/// The backoff class of module 158390, shared with the voice connection.
pub use dc_proto::backoff;
mod compression;

use backoff::Backoff;
use compression::{Compression, Inflater};
use dc_proto::identity::{IdentifyState, Identity};
use dc_proto::op::Op;
use dc_proto::qos::Qos;
use dc_proto::secrets::Token;
use dc_proto::{etf, pin, scratch};
use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static JSON_ENCODING: AtomicBool = AtomicBool::new(false);

/// Switches gateway WebSocket encoding between ETF (default) and JSON on new connections.
pub fn set_json_encoding(enabled: bool) {
    JSON_ENCODING.store(enabled, Ordering::Relaxed);
}
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{self, Message};
use tracing::{debug, info, warn};

/// `tu` in module 868: the `helloTimeout` set as `_connect` begins, so it covers the socket's connect and OP_HELLO.
const HELLO_TIMEOUT: Duration = Duration::from_secs(30);
/// The most the socket's TCP connect and TLS handshake may take, as the HTTP client's connect timeout: a connect that
/// hangs (one routed to a dead address) is given up and tried again on a new one, with a new name lookup, after the
/// backoff, instead of holding the start until the HELLO deadline.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// `t_` in module 868: past this since the last ack, a session is not worth resuming.
const RESUME_WINDOW: Duration = Duration::from_secs(180);
const AUTHENTICATION_FAILED: u16 = 4004;
const CLOSE_RECONNECT: u16 = 4000;
const MAX_FAILS_BEFORE_RESET: u32 = 4;
const MAX_PENDING_SENDS: usize = 64;

type Socket = WebSocketStream<dc_http::Upgraded>;

#[derive(Debug)]
pub enum Event {
    Dispatch {
        name: String,
        data: Value,
    },
    Connected,
    Reconnecting {
        delay: Duration,
    },
    Closed {
        code: u16,
        reason: String,
    },
    AuthenticationFailed,
    /// `_reset` (module 868): the session is gone (four failed reconnects, or 4004) and the next connection
    /// identifies. The official client dispatches `CONNECTION_CLOSED` here, which ends the voice connection.
    Reset,
}

/// What the operating system reported, as module 225123 hands it to the socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemEvent {
    /// `networkStateChange(5e3, "network detected online.")`.
    NetworkOnline,
    /// `networkStateChange(15e3, "network detected offline.", !1)`.
    NetworkOffline,
    /// `expeditedHeartbeat(5e3, "power monitor resumed")`.
    PowerResumed,
    /// `APP_STATE_UPDATE` to active on the desktop client: `resetBackoff("App state is active")`.
    AppActive,
}

/// `expeditedHeartbeat(timeout, reason, reset, closeUnestablished)`, or `None` for `resetBackoff(reason, true)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Expedite {
    pub timeout: Duration,
    /// Not connected: reset the backoff and reconnect at once.
    pub reset: bool,
    /// With `reset`, a socket still connecting is closed and opened again (`resetBackoff`'s second argument).
    pub close_unestablished: bool,
}

impl SystemEvent {
    pub fn expedite(self) -> Option<Expedite> {
        match self {
            Self::NetworkOnline => Some(Expedite {
                timeout: Duration::from_secs(5),
                reset: true,
                close_unestablished: false,
            }),
            Self::NetworkOffline => Some(Expedite {
                timeout: Duration::from_secs(15),
                reset: false,
                close_unestablished: false,
            }),
            Self::PowerResumed => Some(Expedite {
                timeout: Duration::from_secs(5),
                reset: true,
                close_unestablished: true,
            }),
            Self::AppActive => None,
        }
    }
}

#[derive(Debug)]
pub enum Command {
    Send {
        op: Op,
        data: Value,
    },
    /// The session's QoS state changed (`handleActiveStateChange`, module 890662).
    SetQos(Qos),
    /// The account's token was renewed: the next identify or resume uses it.
    SetToken(Token),
    /// The network came or went, the machine woke, the app became active.
    System(SystemEvent),
    /// A probe of the app's own (not in the pinned client): a heartbeat now, and the socket is closed and resumed when
    /// nothing at all is read from it within the timeout. Any frame counts, so a slow socket still delivering what it
    /// queued is kept; the ack flag and the heartbeat timer are left alone. Nothing happens before the session is
    /// established or while a probe is out.
    Expedite(Duration),
    Shutdown,
}

pub struct Config {
    pub token: Token,
    pub identity: Identity,
    pub state: IdentifyState,
}

/// The part of an event's data a watching session reads, by the event's name; `None` for one it has no use for.
pub type Reads = fn(&str) -> Option<etf::Part>;

#[derive(Debug, PartialEq)]
enum Next {
    Reconnect,
    ReconnectNow,
    Stop,
}

struct Session {
    config: Config,
    events: mpsc::UnboundedSender<Event>,
    commands: mpsc::UnboundedReceiver<Command>,
    backoff: Backoff,
    seq: u64,
    session_id: Option<String>,
    resume_url: Option<String>,
    last_ack: Option<Instant>,
    qos: QosState,
    identified: bool,
    pending_sends: VecDeque<(Op, Value)>,
    /// `nextReconnectIsImmediate`: set by a backoff reset, the next reconnect does not wait.
    immediate: bool,
    /// READY or RESUMED came on this socket (`SESSION_ESTABLISHED`).
    established: bool,
    /// A RESUME went out on this socket (`RESUMING`).
    resuming: bool,
    /// The counts of the `gateway minute:` line, and when it is due.
    pulse: Pulse,
    minute_due: tokio::time::Instant,
    /// The last op 4 that put this account in a voice channel or call, until one takes it out. A shutdown sends
    /// the leave itself: a call left open at exit stays open on the service for minutes (a DM call's message then
    /// reads "lasted 2 minutes" for a call that ended at once).
    voice: Option<serde_json::Value>,
    socket_json: bool,
    compression: Compression,
    /// Set for a session that only watches ([`spawn_watching`]).
    reads: Option<Reads>,
}

fn gateway_url_for(base: &str, json: bool, compression: Compression) -> String {
    let encoding = if json { "json" } else { "etf" };
    format!(
        "{}/?encoding={}&v={}&compress={}",
        base.trim_end_matches('/'),
        encoding,
        pin::API_VERSION,
        compression.query_value(),
    )
}

pub fn gateway_url(base: &str) -> String {
    gateway_url_for(
        base,
        JSON_ENCODING.load(Ordering::Relaxed),
        Compression::ZstdStream,
    )
}

/// `heartbeatQOSState` of module 890662: the payload the next heartbeat sends, and the state reported after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QosState {
    current: Qos,
    upcoming: Option<Qos>,
}

impl QosState {
    /// The first report. `handleActiveStateChange` on a null `currentPayload` makes it the current and the upcoming
    /// payload at once, one object, which the next heartbeat consumes as one.
    fn new(first: Qos) -> Self {
        Self {
            current: first,
            upcoming: None,
        }
    }

    /// `handleActiveStateChange`: an active state marks the current payload active at once, the reasons merged; if
    /// it was not active and the session is established or resuming, that payload is the heartbeat to send now. An
    /// inactive state waits for the heartbeat that consumes it. Neither touches the ack flag or the heartbeat timer.
    fn report(&mut self, next: Qos, established: bool) -> Option<Qos> {
        let was_inactive = !self.current.active();
        let mut now = None;
        if next.active() {
            self.current = self.current.merged(next);
            if was_inactive && established {
                now = Some(self.consume());
            }
        }
        self.upcoming = Some(next);
        now
    }

    /// `_consumeQOSPayload`: the payload a heartbeat sends; the upcoming state becomes the current one.
    fn consume(&mut self) -> Qos {
        let sent = self.current;
        self.current = self.upcoming.take().unwrap_or(sent);
        sent
    }

    /// The state `getIsUserActive` reads for IDENTIFY: the upcoming one first.
    fn identifying(&self) -> Qos {
        self.upcoming.unwrap_or(self.current)
    }
}

/// Past the heartbeat interval and this without a frame, the socket stalled: even an idle session reads an ACK
/// every interval.
const STALL_MARGIN: Duration = Duration::from_secs(10);
/// The interval assumed before HELLO names one.
const DEFAULT_INTERVAL: Duration = Duration::from_millis(41_250);
/// A minute with no dispatch after one with at least this many: the socket kept going but nothing was delivered.
const BUSY_MINUTE: u32 = 20;
/// How often the gateway's counts are logged.
const MINUTE: Duration = Duration::from_secs(60);

/// The counts behind the `gateway minute:` line: what the socket delivered, the longest time without a frame, and
/// how the heartbeats fared. Counts, durations and one flag only, nothing of what the frames say.
#[derive(Debug, Default)]
struct Pulse {
    minute: MinuteCounts,
    /// When the last frame came, kept across minutes so a silence spanning two of them is measured whole.
    last_frame: Option<Instant>,
    /// When the heartbeat now waiting for its ACK went out.
    heartbeat_sent: Option<Instant>,
    /// The QoS `active` of the last heartbeat sent.
    qos_active: Option<bool>,
    /// The heartbeat interval HELLO named.
    interval: Option<Duration>,
    /// The dispatches of the minute before.
    previous_dispatches: u32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct MinuteCounts {
    frames: u32,
    dispatches: u32,
    longest_gap: Duration,
    acks: u32,
    ack_rtt_total: Duration,
    ack_rtt_max: Duration,
    timer_late_max: Duration,
}

/// One minute of [`Pulse`].
#[derive(Debug, PartialEq)]
struct MinuteReport {
    counts: MinuteCounts,
    qos_active: Option<bool>,
    previous_dispatches: u32,
    stall_after: Duration,
}

impl Pulse {
    /// A frame was read; `dispatch` for op 0.
    fn frame(&mut self, now: Instant, dispatch: bool) {
        if let Some(last) = self.last_frame {
            let gap = now.saturating_duration_since(last);
            self.minute.longest_gap = self.minute.longest_gap.max(gap);
        }
        self.last_frame = Some(now);
        self.minute.frames += 1;
        self.minute.dispatches += u32::from(dispatch);
    }

    fn heartbeat_sent(&mut self, now: Instant, qos_active: bool) {
        self.heartbeat_sent = Some(now);
        self.qos_active = Some(qos_active);
    }

    /// An ACK: the round trip of the heartbeat it answers.
    fn ack(&mut self, now: Instant) {
        if let Some(sent) = self.heartbeat_sent.take() {
            let rtt = now.saturating_duration_since(sent);
            self.minute.acks += 1;
            self.minute.ack_rtt_total += rtt;
            self.minute.ack_rtt_max = self.minute.ack_rtt_max.max(rtt);
        }
    }

    /// The periodic heartbeat's timer fired `late` after its deadline: the drive loop was not polled meanwhile.
    fn timer_fired(&mut self, late: Duration) {
        self.minute.timer_late_max = self.minute.timer_late_max.max(late);
    }

    /// The minute ends: its counts, which start again. A silence still running counts as a gap so far.
    fn roll(&mut self, now: Instant) -> MinuteReport {
        let mut counts = std::mem::take(&mut self.minute);
        if let Some(last) = self.last_frame {
            counts.longest_gap = counts.longest_gap.max(now.saturating_duration_since(last));
        }
        let previous_dispatches = std::mem::replace(&mut self.previous_dispatches, counts.dispatches);
        MinuteReport {
            counts,
            qos_active: self.qos_active,
            previous_dispatches,
            stall_after: self.interval.unwrap_or(DEFAULT_INTERVAL) + STALL_MARGIN,
        }
    }
}

impl MinuteReport {
    /// Longer than a heartbeat interval without even an ACK.
    fn stalled(&self) -> bool {
        self.counts.longest_gap > self.stall_after
    }

    /// Nothing delivered right after a busy minute, while the socket kept answering.
    fn held(&self) -> bool {
        self.counts.dispatches == 0 && self.previous_dispatches >= BUSY_MINUTE && !self.stalled()
    }
}

impl std::fmt::Display for MinuteReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let counts = &self.counts;
        let average = counts
            .ack_rtt_total
            .checked_div(counts.acks)
            .unwrap_or_default();
        let qos = match self.qos_active {
            Some(true) => "true",
            Some(false) => "false",
            None => "none",
        };
        write!(
            f,
            "frames={} dispatches={} longest_gap={:.1}s ack_rtt_max={}ms ack_rtt_avg={}ms heartbeat_late_max={}ms \
             qos_active={qos}",
            counts.frames,
            counts.dispatches,
            counts.longest_gap.as_secs_f64(),
            counts.ack_rtt_max.as_millis(),
            average.as_millis(),
            counts.timer_late_max.as_millis(),
        )
    }
}

/// Runs on the current tokio runtime until `Shutdown` or an authentication failure.
pub fn spawn(
    config: Config,
) -> (
    mpsc::UnboundedSender<Command>,
    mpsc::UnboundedReceiver<Event>,
) {
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    tokio::spawn(Session::new(config, event_tx, command_rx).run());
    (command_tx, event_rx)
}

/// As [`spawn`], for a session that is open beside the one on screen and only listens. It hands on what `reads` asks
/// for and steps over everything else as it lies in the frame, and it holds little between frames: `zlib-stream`
/// keeps a window of 32 KiB where `zstd-stream` keeps megabytes, and the buffers are small. It takes no part in the
/// recording and the start times of the app, which are the main session's.
pub fn spawn_watching(
    config: Config,
    reads: Reads,
) -> (
    mpsc::UnboundedSender<Command>,
    mpsc::UnboundedReceiver<Event>,
) {
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    tokio::spawn(Session::watching(config, event_tx, command_rx, reads).run());
    (command_tx, event_rx)
}

/// The socket's read buffer in a watching session.
const WATCHING_READ_BUFFER: usize = 8 * 1024;

impl Session {
    fn watching(
        config: Config,
        events: mpsc::UnboundedSender<Event>,
        commands: mpsc::UnboundedReceiver<Command>,
        reads: Reads,
    ) -> Self {
        Self {
            reads: Some(reads),
            compression: Compression::ZlibStream,
            ..Self::new(config, events, commands)
        }
    }

    fn new(
        config: Config,
        events: mpsc::UnboundedSender<Event>,
        commands: mpsc::UnboundedReceiver<Command>,
    ) -> Self {
        Self {
            qos: QosState::new(config.state.qos),
            identified: false,
            pending_sends: VecDeque::new(),
            immediate: false,
            established: false,
            resuming: false,
            pulse: Pulse::default(),
            minute_due: tokio::time::Instant::now() + MINUTE,
            config,
            events,
            commands,
            backoff: Backoff::new(Duration::from_secs(1), Duration::from_secs(60)),
            seq: 0,
            session_id: None,
            resume_url: None,
            last_ack: None,
            voice: None,
            socket_json: false,
            compression: Compression::ZstdStream,
            reads: None,
        }
    }

    /// `isSessionEstablished`: `SESSION_ESTABLISHED` or `RESUMING`.
    fn session_established(&self) -> bool {
        self.established || self.resuming
    }

    fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    async fn run(mut self) {
        loop {
            let attempt = tokio::time::Instant::now();
            let next = match tokio::time::timeout(CONNECT_TIMEOUT, self.connect()).await {
                Ok(Ok(socket)) => self.drive(socket, attempt + HELLO_TIMEOUT).await,
                Ok(Err(error)) => {
                    warn!("gateway connect failed: {error}");
                    Next::Reconnect
                }
                Err(_) => {
                    warn!(
                        "gateway connect timed out after {} ms",
                        CONNECT_TIMEOUT.as_millis()
                    );
                    // As the HELLO timeout does (`setResumeUrl(null)`): the next attempt goes to the main endpoint.
                    self.resume_url = None;
                    Next::Reconnect
                }
            };
            match next {
                Next::Stop => return,
                Next::ReconnectNow => {}
                Next::Reconnect if std::mem::take(&mut self.immediate) => {
                    info!("gateway reconnecting immediately after a backoff reset");
                }
                Next::Reconnect => {
                    let delay = self.backoff.fail(&mut rand::rng());
                    if self.backoff.fails() > MAX_FAILS_BEFORE_RESET {
                        self.reset();
                    }
                    self.emit(Event::Reconnecting { delay });
                    if self.wait(delay).await == Next::Stop {
                        return;
                    }
                }
            }
        }
    }

    /// `_reset`: forget the session; the app hears it once.
    fn reset(&mut self) {
        let had_session = self.session_id.is_some();
        self.session_id = None;
        self.seq = 0;
        if had_session {
            self.emit(Event::Reset);
        }
    }

    /// The backoff wait between connections. Commands still arrive: sends queue for the next session, and a system
    /// event that resets the backoff ends the wait (`resetBackoff` while `willReconnect()`: `_connect()` at once).
    async fn wait(&mut self, delay: Duration) -> Next {
        let until = tokio::time::Instant::now() + delay;
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(until) => return Next::Reconnect,
                command = self.commands.recv() => match command {
                    None | Some(Command::Shutdown) => return Next::Stop,
                    Some(Command::SetQos(qos)) => {
                        self.qos.report(qos, false);
                    }
                    Some(Command::SetToken(token)) => self.config.token = token,
                    Some(Command::Send { op, data }) => {
                        if op == Op::VoiceStateUpdate {
                            self.voice = (!data["channel_id"].is_null()).then(|| data.clone());
                        }
                        enqueue_pending_send(&mut self.pending_sends, op, data);
                    }
                    Some(Command::System(event)) => {
                        if event.expedite().is_none_or(|expedite| expedite.reset) {
                            info!(?event, "gateway backoff reset; reconnecting now");
                            self.backoff.succeed();
                            return Next::ReconnectNow;
                        }
                    }
                    Some(Command::Expedite(_)) => {}
                },
            }
        }
    }

    /// The socket the web app's page opens: Chromium's handshake and upgrade headers (`dc_http::chromium`), from
    /// the page's origin, with its user agent and language.
    async fn connect(&mut self) -> Result<Socket, dc_http::chromium::SocketError> {
        let base = self.resume_url.as_deref().unwrap_or(pin::GATEWAY_ENDPOINT);
        let json = self.reads.is_none() && JSON_ENCODING.load(Ordering::Relaxed);
        self.socket_json = json;
        let url = gateway_url_for(base, json, self.compression);
        info!("gateway connecting to {base}");
        if self.reads.is_none() {
            dc_proto::replay::record_gateway_send("connect", None, &Value::Null);
        }
        let url = dc_proto::replay::rewrite(&url);
        let config = WebSocketConfig::default()
            .max_message_size(None)
            .max_frame_size(None);
        let config = match self.reads {
            Some(_) => config.read_buffer_size(WATCHING_READ_BUFFER).write_buffer_size(0),
            None => config,
        };
        dc_http::chromium::websocket(
            url.as_ref(),
            pin::WEBAPP_ORIGIN,
            &self.config.identity.system.locale,
            config,
        )
        .await
    }

    async fn send(
        &self,
        socket: &mut Socket,
        op: Op,
        data: Value,
    ) -> Result<(), tungstenite::Error> {
        let body = json!({"op": op as u8, "d": data});
        let msg = if self.socket_json {
            let text = serde_json::to_string(&body).unwrap_or_default();
            Message::Text(text.into())
        } else {
            Message::Binary(etf::pack(&body).into())
        };
        if self.reads.is_none() && dc_proto::replay::recording() {
            dc_proto::replay::record_gateway_send("send", Some(op as u64), &data);
        }
        let sent = socket.send(msg).await;
        if op == Op::Identify && self.reads.is_none() {
            dc_proto::replay::stage("gw_identify_sent", Duration::ZERO);
        }
        sent
    }

    async fn flush_pending_sends(&mut self, socket: &mut Socket) -> Result<(), tungstenite::Error> {
        while let Some((op, data)) = self.pending_sends.pop_front() {
            if let Err(error) = self.send(socket, op, data.clone()).await {
                self.pending_sends.push_front((op, data));
                return Err(error);
            }
        }
        Ok(())
    }

    fn resumable(&self) -> bool {
        self.session_id.is_some()
            && self
                .last_ack
                .is_none_or(|ack| ack.elapsed() <= RESUME_WINDOW)
    }

    async fn resume_or_identify(&mut self, socket: &mut Socket) -> Result<(), tungstenite::Error> {
        if self.resumable() {
            let session_id = self.session_id.clone();
            info!("gateway resuming at seq {}", self.seq);
            let data = json!({"token": self.config.token.expose(), "session_id": session_id, "seq": self.seq});
            self.resuming = true;
            self.send(socket, Op::Resume, data).await?;
        } else {
            self.identify(socket).await?;
        }
        self.last_ack = Some(Instant::now());
        Ok(())
    }

    async fn identify(&mut self, socket: &mut Socket) -> Result<(), tungstenite::Error> {
        self.seq = 0;
        self.session_id = None;
        self.resuming = false;
        info!("gateway identifying");
        let state = IdentifyState {
            qos: self.qos.identifying(),
            ..self.config.state.clone()
        };
        let data = self.config.identity.identify(&self.config.token, &state);
        self.send(socket, Op::Identify, data).await
    }

    /// `_sendHeartbeat`: every heartbeat consumes the QoS state.
    async fn heartbeat(&mut self, socket: &mut Socket) -> Result<(), tungstenite::Error> {
        let qos = self.qos.consume();
        self.send_heartbeat(socket, qos).await
    }

    async fn send_heartbeat(
        &mut self,
        socket: &mut Socket,
        qos: Qos,
    ) -> Result<(), tungstenite::Error> {
        self.pulse.heartbeat_sent(Instant::now(), qos.active());
        self.send(
            socket,
            Op::QosHeartbeat,
            json!({"seq": self.seq, "qos": qos.payload()}),
        )
        .await
    }

    fn on_dispatch(&mut self, name: &str, data: &Value) {
        match name {
            "READY" => {
                self.session_id = data["session_id"].as_str().map(str::to_owned);
                self.resume_url = data["resume_gateway_url"]
                    .as_str()
                    .map(|url| url.trim_end_matches('/').to_owned());
                self.config.state.qos_derived = data["qos_token"].as_str().map(str::to_owned);
                self.backoff.succeed();
            }
            "READY_SUPPLEMENTAL" | "RESUMED" => self.backoff.succeed(),
            _ => {}
        }
        if matches!(name, "READY" | "RESUMED") {
            self.established = true;
        }
    }

    fn on_decompression_error(&mut self, error: &std::io::Error) -> Next {
        if self.compression == Compression::ZstdStream {
            warn!(%error, "gateway: zstd-stream failed; reconnecting with zlib-stream");
            self.compression = Compression::ZlibStream;
            Next::ReconnectNow
        } else {
            warn!(
                %error,
                compression = self.compression.query_value(),
                "gateway decompression failed"
            );
            Next::Reconnect
        }
    }

    async fn drive(&mut self, mut socket: Socket, hello_by: tokio::time::Instant) -> Next {
        self.identified = false;
        self.established = false;
        self.resuming = false;
        self.immediate = false;
        let inflater = match self.reads {
            Some(_) => Inflater::small(self.compression),
            None => Inflater::new(self.compression),
        };
        let mut inflater = match inflater {
            Ok(inflater) => inflater,
            Err(error) => {
                let _ = close(&mut socket, CLOSE_RECONNECT).await;
                return self.on_decompression_error(&error);
            }
        };
        let hello_deadline = tokio::time::sleep_until(hello_by);
        tokio::pin!(hello_deadline);
        let mut hello_seen = false;
        let mut heartbeat_interval = Duration::from_secs(u64::MAX / 4);
        let heartbeat = tokio::time::sleep(heartbeat_interval);
        tokio::pin!(heartbeat);
        let mut acked = true;
        // `expeditedHeartbeatTimeout`.
        let far = tokio::time::Instant::now() + Duration::from_secs(u64::MAX / 8);
        let expedited = tokio::time::sleep_until(far);
        tokio::pin!(expedited);
        let mut expediting = false;
        // The app's probe (`Command::Expedite`): its deadline, cleared by any frame read.
        let probe = tokio::time::sleep_until(far);
        tokio::pin!(probe);
        let mut probing = false;
        let minute = tokio::time::sleep_until(self.minute_due);
        tokio::pin!(minute);

        loop {
            tokio::select! {
                () = &mut hello_deadline, if !hello_seen => {
                    warn!("gateway timed out waiting for HELLO");
                    self.resume_url = None;
                    return Next::Reconnect;
                }
                () = &mut expedited, if expediting => {
                    expediting = false;
                    if !acked {
                        warn!("gateway expedited heartbeat was not acknowledged");
                        let _ = close(&mut socket, CLOSE_RECONNECT).await;
                        return Next::Reconnect;
                    }
                }
                () = &mut probe, if probing => {
                    warn!("gateway read nothing after a probe heartbeat");
                    let _ = close(&mut socket, CLOSE_RECONNECT).await;
                    return Next::Reconnect;
                }
                () = &mut minute, if self.reads.is_none() => {
                    let report = self.pulse.roll(Instant::now());
                    debug!("gateway minute: {report}");
                    if report.stalled() {
                        info!(
                            "gateway went {:.1} s without a frame ({report})",
                            report.counts.longest_gap.as_secs_f64()
                        );
                    } else if report.held() {
                        info!(
                            "gateway delivered no events after {} the minute before ({report})",
                            report.previous_dispatches
                        );
                    }
                    self.minute_due = tokio::time::Instant::now() + MINUTE;
                    minute.as_mut().reset(self.minute_due);
                }
                () = &mut heartbeat => {
                    let late = tokio::time::Instant::now().saturating_duration_since(heartbeat.deadline());
                    self.pulse.timer_fired(late);
                    if !acked {
                        // `_doHeartbeatInterval`: a pending expedited heartbeat has its own deadline.
                        if expediting {
                            heartbeat.as_mut().reset(tokio::time::Instant::now() + heartbeat_interval);
                            continue;
                        }
                        warn!("gateway heartbeat was not acknowledged");
                        let _ = close(&mut socket, CLOSE_RECONNECT).await;
                        return Next::Reconnect;
                    }
                    acked = false;
                    if self.heartbeat(&mut socket).await.is_err() {
                        return Next::Reconnect;
                    }
                    heartbeat.as_mut().reset(tokio::time::Instant::now() + heartbeat_interval);
                }
                command = self.commands.recv() => match command {
                    None | Some(Command::Shutdown) => {
                        if let Some(leave) = voice_leave(self.voice.as_ref()) {
                            let _ = self.send(&mut socket, Op::VoiceStateUpdate, leave).await;
                        }
                        let _ = close(&mut socket, 1000).await;
                        return Next::Stop;
                    }
                    Some(Command::SetQos(qos)) => {
                        if let Some(now) = self.qos.report(qos, self.session_established())
                            && self.send_heartbeat(&mut socket, now).await.is_err()
                        {
                            return Next::Reconnect;
                        }
                    }
                    Some(Command::SetToken(token)) => self.config.token = token,
                    Some(Command::System(event)) => match event.expedite() {
                        Some(expedite) if hello_seen => {
                            debug!(?event, "gateway expedited heartbeat");
                            acked = false;
                            if self.heartbeat(&mut socket).await.is_err() {
                                return Next::Reconnect;
                            }
                            expedited.as_mut().reset(tokio::time::Instant::now() + expedite.timeout);
                            expediting = true;
                        }
                        Some(Expedite { reset: false, .. }) => {}
                        // `resetBackoff`: the backoff starts over and the next reconnect is immediate; a socket that
                        // is not yet established is closed now when asked to.
                        other => {
                            info!(?event, "gateway backoff reset");
                            self.backoff.succeed();
                            self.immediate = true;
                            if !self.established && other.is_none_or(|e| e.close_unestablished) {
                                let _ = close(&mut socket, CLOSE_RECONNECT).await;
                                return Next::ReconnectNow;
                            }
                        }
                    },
                    Some(Command::Expedite(timeout)) => {
                        if self.established && !probing {
                            debug!("gateway probe heartbeat");
                            if self.heartbeat(&mut socket).await.is_err() {
                                return Next::Reconnect;
                            }
                            probe.as_mut().reset(tokio::time::Instant::now() + timeout);
                            probing = true;
                        }
                    }
                    Some(Command::Send { op, data }) => {
                        if op == Op::VoiceStateUpdate {
                            self.voice = (!data["channel_id"].is_null()).then(|| data.clone());
                        }
                        if !self.identified {
                            enqueue_pending_send(&mut self.pending_sends, op, data);
                        } else if self.send(&mut socket, op, data).await.is_err() {
                            return Next::Reconnect;
                        }
                    }
                },
                frame = socket.next() => {
                    if matches!(frame, Some(Ok(_))) {
                        probing = false;
                    }
                    let decoding = Instant::now();
                    let mut inflated = None;
                    let (mut payload, frame_bytes): (Value, usize) = match frame {
                        Some(Ok(Message::Binary(bytes))) => {
                            let frame_len = bytes.len();
                            let raw = match inflater.feed(&bytes) {
                                Ok(Some(raw)) => raw,
                                Ok(None) => continue,
                                Err(error) => {
                                    let _ = close(&mut socket, CLOSE_RECONNECT).await;
                                    return self.on_decompression_error(&error);
                                }
                            };
                            inflated = Some(Instant::now());
                            let parsed = scratch::scope_for(raw.len(), || {
                                if self.socket_json {
                                    serde_json::from_slice::<Value>(&raw).map_err(|e| e.to_string())
                                } else if let Some(reads) = self.reads {
                                    read_frame(&raw, reads).map_err(|e| e.to_string())
                                } else {
                                    etf::unpack(&raw).map_err(|e| e.to_string())
                                }
                            });
                            match parsed {
                                Ok(payload) => (payload, frame_len),
                                Err(error) => {
                                    warn!("gateway payload did not decode: {error}");
                                    return Next::Reconnect;
                                }
                            }
                        }
                        Some(Ok(Message::Text(text))) if self.socket_json => {
                            let frame_len = text.len();
                            match scratch::scope_for(frame_len, || serde_json::from_str::<Value>(&text)) {
                                Ok(payload) => (payload, frame_len),
                                Err(error) => {
                                    warn!("gateway json text payload did not decode: {error}");
                                    return Next::Reconnect;
                                }
                            }
                        }
                        Some(Ok(Message::Close(frame))) => {
                            let (code, reason) = frame.map_or((1000, String::new()), |f| (u16::from(f.code), f.reason.to_string()));
                            return self.on_close(code, reason);
                        }
                        Some(Ok(_)) => continue,
                        Some(Err(error)) => {
                            warn!("gateway socket error: {error}");
                            return Next::Reconnect;
                        }
                        None => return self.on_close(1006, "stream ended".to_owned()),
                    };
                    if self.reads.is_none() {
                        dc_proto::replay::record_gateway_recv(decoding, &payload);
                    }
                    self.pulse.frame(decoding, payload["op"].as_u64() == Some(Op::Dispatch as u64));
                    if payload["t"] == "READY" && self.reads.is_none() {
                        // Where the READY frame's time went: read off the socket, inflated, unpacked (`start_trace`).
                        dc_proto::replay::stage("gw_ready_read", decoding.elapsed());
                        if let Some(inflated) = inflated {
                            dc_proto::replay::stage("gw_ready_inflated", inflated.elapsed());
                        }
                        dc_proto::replay::stage("gw_ready_unpacked", Duration::ZERO);
                    }
                    let op = payload["op"].as_u64().and_then(Op::from_u64);
                    match op {
                        Some(Op::Hello) => {
                            hello_seen = true;
                            let millis = payload["d"]["heartbeat_interval"].as_u64().unwrap_or(41_250);
                            heartbeat_interval = Duration::from_millis(millis);
                            self.pulse.interval = Some(heartbeat_interval);
                            let first = rand::rng().random_range(0..millis.max(1));
                            heartbeat.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(first));
                            acked = true;
                            debug!("gateway hello, heartbeat every {millis} ms");
                            self.emit(Event::Connected);
                            if self.resume_or_identify(&mut socket).await.is_err() {
                                return Next::Reconnect;
                            }
                            self.identified = true;
                            if self.flush_pending_sends(&mut socket).await.is_err() {
                                return Next::Reconnect;
                            }
                        }
                        Some(Op::HeartbeatAck) => {
                            self.pulse.ack(Instant::now());
                            acked = true;
                            if std::mem::take(&mut expediting) {
                                debug!("gateway expedited heartbeat succeeded");
                            }
                            self.last_ack = Some(Instant::now());
                        }
                        Some(Op::Heartbeat) => {
                            if self.heartbeat(&mut socket).await.is_err() {
                                return Next::Reconnect;
                            }
                            heartbeat.as_mut().reset(tokio::time::Instant::now() + heartbeat_interval);
                        }
                        Some(Op::Reconnect) => {
                            let _ = close(&mut socket, CLOSE_RECONNECT).await;
                            return Next::ReconnectNow;
                        }
                        Some(Op::InvalidSession) => {
                            let resumable = payload["d"].as_bool().unwrap_or(false);
                            info!("gateway invalid session, resumable: {resumable}");
                            self.identified = false;
                            let sent = if resumable {
                                self.resume_or_identify(&mut socket).await
                            } else {
                                self.identify(&mut socket).await
                            };
                            if sent.is_err() {
                                return Next::Reconnect;
                            }
                            self.identified = true;
                            if self.flush_pending_sends(&mut socket).await.is_err() {
                                return Next::Reconnect;
                            }
                        }
                        Some(Op::Dispatch) => {
                            if let Some(seq) = payload["s"].as_u64() {
                                self.seq = seq;
                            }
                            let name = payload["t"].as_str().unwrap_or_default().to_owned();
                            let read = self.reads.is_none() || payload.get("d").is_some();
                            let data = take_data(&mut payload);
                            let decode_ms = decoding.elapsed().as_millis();
                            if decode_ms >= 5 {
                                debug!(
                                    "gateway {name} decoded in {decode_ms} ms from {frame_bytes} compressed bytes",
                                );
                            }
                            self.on_dispatch(&name, &data);
                            let ready = name == "READY";
                            if read {
                                self.emit(Event::Dispatch { name, data });
                            }
                            // `CONNECTION_OPEN` -> `handleUpdateTimeSpentSessionId` (modules 903063, 890662): a
                            // heartbeat as the session is established, so a state reported before READY goes out now
                            // and not a whole interval later. It leaves the ack flag and the timer alone.
                            if ready && self.heartbeat(&mut socket).await.is_err() {
                                return Next::Reconnect;
                            }
                        }
                        _ => debug!("gateway op {} ignored", payload["op"]),
                    }
                }
            }
        }
    }

    fn on_close(&mut self, code: u16, reason: String) -> Next {
        info!("gateway closed: {code}");
        self.emit(Event::Closed { code, reason });
        if code == AUTHENTICATION_FAILED {
            self.reset();
            self.emit(Event::AuthenticationFailed);
            return Next::Stop;
        }
        Next::Reconnect
    }
}

async fn close(socket: &mut Socket, code: u16) -> Result<(), tungstenite::Error> {
    socket
        .close(Some(CloseFrame {
            code: CloseCode::from(code),
            reason: "".into(),
        }))
        .await
}

/// A frame as a watching session reads it: the payload with no `d` when `reads` has no use for the event.
fn read_frame(raw: &[u8], reads: Reads) -> Result<Value, etf::EtfError> {
    let frame = etf::unpack_frame(raw, reads)?;
    let mut payload = json!({"op": frame.op, "s": frame.seq, "t": frame.name});
    if let Some(data) = frame.data {
        payload["d"] = data;
    }
    Ok(payload)
}

/// The `d` of a payload, moved out of it: a READY is tens of megabytes as a tree, so it is never held twice.
fn take_data(payload: &mut Value) -> Value {
    payload
        .get_mut("d")
        .map(Value::take)
        .unwrap_or_default()
}

fn enqueue_pending_send(queue: &mut VecDeque<(Op, Value)>, op: Op, data: Value) {
    if queue.len() >= MAX_PENDING_SENDS {
        queue.pop_front();
    }
    queue.push_back((op, data));
}

/// The op 4 that undoes `last`: the same guild (null for a DM call) with a null channel, no camera.
pub fn voice_leave(last: Option<&serde_json::Value>) -> Option<serde_json::Value> {
    let mut leave = last?.clone();
    leave["channel_id"] = serde_json::Value::Null;
    leave["self_video"] = serde_json::Value::Bool(false);
    Some(leave)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A session that has been ready once: it has a session id to resume.
    fn test_session(
        events: mpsc::UnboundedSender<Event>,
        commands: mpsc::UnboundedReceiver<Command>,
    ) -> Session {
        let config = Config {
            token: Token::new("t"),
            identity: Identity::new(),
            state: IdentifyState::default(),
        };
        let mut session = Session::new(config, events, commands);
        session.session_id = Some("s".into());
        session
    }

    const INACTIVE: Qos = Qos {
        foregrounded: false,
        rtc_connected: false,
    };
    const FOCUSED: Qos = Qos {
        foregrounded: true,
        rtc_connected: false,
    };
    const IN_CALL: Qos = Qos {
        foregrounded: false,
        rtc_connected: true,
    };

    #[test]
    fn becoming_active_on_an_established_session_sends_one_heartbeat_now() {
        let mut qos = QosState::new(INACTIVE);
        assert_eq!(qos.report(FOCUSED, true), Some(FOCUSED));
        // Toggling within the same interval: the current payload stays active until a heartbeat consumes the blur.
        assert_eq!(qos.report(INACTIVE, true), None);
        assert_eq!(qos.report(FOCUSED, true), None);
        assert_eq!(qos.consume(), FOCUSED);
        assert_eq!(qos.consume(), FOCUSED);
    }

    #[test]
    fn becoming_active_before_the_session_is_established_waits_for_the_heartbeat() {
        let mut qos = QosState::new(INACTIVE);
        assert_eq!(qos.report(FOCUSED, false), None);
        assert_eq!(qos.consume(), FOCUSED);
    }

    #[test]
    fn going_inactive_shows_in_the_heartbeat_after_the_next() {
        let mut qos = QosState::new(FOCUSED);
        assert_eq!(qos.report(INACTIVE, true), None);
        assert_eq!(qos.consume(), FOCUSED);
        assert_eq!(qos.consume(), INACTIVE);
        assert_eq!(qos.consume(), INACTIVE);
    }

    #[test]
    fn an_active_report_merges_its_reasons_into_the_payload_on_its_way() {
        let mut qos = QosState::new(FOCUSED);
        assert_eq!(qos.report(IN_CALL, true), None);
        assert_eq!(qos.consume(), FOCUSED.merged(IN_CALL));
        assert_eq!(qos.consume(), IN_CALL);
    }

    #[test]
    fn a_report_left_waiting_behind_the_immediate_heartbeat_goes_out_next() {
        // Module 890662 sends the immediate heartbeat before it stores the new state as upcoming, so an inactive
        // state still waiting then becomes the current payload, and the periodic heartbeat after it says inactive.
        let mut qos = QosState::new(INACTIVE);
        assert_eq!(qos.report(INACTIVE, true), None);
        assert_eq!(qos.report(FOCUSED, true), Some(FOCUSED));
        // A blur and focus before the periodic heartbeat send again: the current payload is that inactive state.
        assert_eq!(qos.report(INACTIVE, true), None);
        assert_eq!(qos.report(FOCUSED, true), Some(FOCUSED));
        assert_eq!(qos.consume(), INACTIVE);
        assert_eq!(qos.consume(), FOCUSED);
    }

    #[test]
    fn identify_reads_the_upcoming_state_first() {
        let mut qos = QosState::new(FOCUSED);
        assert!(qos.identifying().active());
        qos.report(INACTIVE, false);
        assert!(!qos.identifying().active());
        let mut qos = QosState::new(INACTIVE);
        qos.report(IN_CALL, false);
        assert_eq!(qos.identifying(), IN_CALL);
    }

    #[test]
    fn a_resume_counts_as_established_for_the_immediate_heartbeat() {
        let (events, _rx) = mpsc::unbounded_channel();
        let (_tx, commands) = mpsc::unbounded_channel();
        let mut session = test_session(events, commands);
        assert!(!session.session_established());
        session.resuming = true;
        assert!(session.session_established());
        session.resuming = false;
        session.established = true;
        assert!(session.session_established());
    }

    #[test]
    fn shutdown_leaves_a_dm_call_with_a_null_channel_and_null_guild() {
        let joined = json!({"guild_id": null, "channel_id": "5", "self_mute": false, "self_deaf": false, "self_video": true});
        let leave = voice_leave(Some(&joined)).expect("a call is open");
        assert!(leave["channel_id"].is_null());
        assert!(leave["guild_id"].is_null());
        assert_eq!(leave["self_video"], json!(false));
    }

    #[test]
    fn system_events_follow_module_225123() {
        let online = SystemEvent::NetworkOnline.expedite().unwrap();
        assert_eq!(online.timeout, Duration::from_secs(5));
        assert!(online.reset && !online.close_unestablished);
        let offline = SystemEvent::NetworkOffline.expedite().unwrap();
        assert_eq!(offline.timeout, Duration::from_secs(15));
        assert!(!offline.reset);
        let resumed = SystemEvent::PowerResumed.expedite().unwrap();
        assert_eq!(resumed.timeout, Duration::from_secs(5));
        assert!(resumed.reset && resumed.close_unestablished);
        assert_eq!(SystemEvent::AppActive.expedite(), None);
    }

    #[tokio::test]
    async fn a_backoff_wait_ends_on_a_reset_and_keeps_sends() {
        let (events, _rx) = mpsc::unbounded_channel();
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let mut session = test_session(events, commands);
        session.backoff.fail(&mut rand::rng());
        commands_tx
            .send(Command::Send {
                op: Op::GuildSubscriptions,
                data: json!({"n": 1}),
            })
            .unwrap();
        commands_tx
            .send(Command::System(SystemEvent::NetworkOffline))
            .unwrap();
        commands_tx
            .send(Command::System(SystemEvent::NetworkOnline))
            .unwrap();
        let started = Instant::now();
        assert_eq!(
            session.wait(Duration::from_secs(30)).await,
            Next::ReconnectNow
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(session.backoff.fails(), 0);
        assert_eq!(
            session.pending_sends.len(),
            1,
            "a send during the wait is kept"
        );
        commands_tx.send(Command::Shutdown).unwrap();
        assert_eq!(session.wait(Duration::from_secs(30)).await, Next::Stop);
    }

    #[test]
    fn a_reset_forgets_the_session_and_says_so_once() {
        let (events, mut rx) = mpsc::unbounded_channel();
        let (_tx, commands) = mpsc::unbounded_channel();
        let mut session = test_session(events, commands);
        session.seq = 9;
        session.reset();
        session.reset();
        assert_eq!((session.session_id.clone(), session.seq), (None, 0));
        assert!(matches!(rx.try_recv(), Ok(Event::Reset)));
        assert!(rx.try_recv().is_err());
    }

    /// What the in-process gateway saw of the client.
    #[derive(Debug, PartialEq)]
    enum Seen {
        Heartbeat,
        Closed(u16),
    }

    /// How the in-process gateway answers a heartbeat.
    #[derive(Clone, Copy)]
    enum Reply {
        Ack,
        Nothing,
        /// A dispatch and no ACK: a slow socket still delivering what it queued.
        Dispatch,
    }

    /// An in-process gateway on 127.0.0.1 with JSON text frames: HELLO, READY after IDENTIFY (its resume url is this
    /// server too), and `reply` to each heartbeat. Returns its url and what it saw.
    async fn fake_gateway(reply: Reply) -> (String, mpsc::UnboundedReceiver<Seen>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (seen, seen_rx) = mpsc::unbounded_channel();
        let resume = url.clone();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            let text = |value: Value| Message::text(value.to_string());
            // No periodic heartbeat falls inside the test.
            let hello = json!({"op": 10, "d": {"heartbeat_interval": 4_000_000_000u64}});
            socket.send(text(hello)).await.unwrap();
            while let Some(Ok(frame)) = socket.next().await {
                match frame {
                    Message::Text(body) => {
                        let payload: Value = serde_json::from_str(&body).unwrap();
                        match payload["op"].as_u64() {
                            Some(2) => {
                                let ready = json!({"op": 0, "s": 1, "t": "READY", "d": {
                                    "session_id": "s", "resume_gateway_url": resume,
                                }});
                                socket.send(text(ready)).await.unwrap();
                            }
                            Some(40) => {
                                let _ = seen.send(Seen::Heartbeat);
                                let answer = match reply {
                                    Reply::Ack => Some(json!({"op": 11})),
                                    Reply::Nothing => None,
                                    Reply::Dispatch => Some(json!({"op": 0, "s": 2, "t": "TYPING_START", "d": {}})),
                                };
                                if let Some(answer) = answer {
                                    socket.send(text(answer)).await.unwrap();
                                }
                            }
                            _ => {}
                        }
                    }
                    Message::Close(frame) => {
                        let _ = seen.send(Seen::Closed(frame.map_or(1005, |f| u16::from(f.code))));
                        break;
                    }
                    _ => {}
                }
            }
        });
        (url, seen_rx)
    }

    /// What the gateway sees next, or a failure instead of a hang.
    async fn next_seen(seen: &mut mpsc::UnboundedReceiver<Seen>) -> Option<Seen> {
        tokio::time::timeout(Duration::from_secs(5), seen.recv())
            .await
            .expect("the gateway saw nothing within 5 s")
    }

    /// A session driving one socket to the fake gateway until READY. It never calls `run`, so nothing reconnects
    /// anywhere: `drive` returns what it would do next.
    async fn ready_on(
        url: String,
    ) -> (
        tokio::task::JoinHandle<Next>,
        mpsc::UnboundedSender<Command>,
    ) {
        let (events, mut events_rx) = mpsc::unbounded_channel();
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let config = Config {
            token: Token::new("t"),
            identity: Identity::new(),
            state: IdentifyState::default(),
        };
        let mut session = Session::new(config, events, commands);
        session.resume_url = Some(url);
        let socket = session.connect().await.unwrap();
        session.socket_json = true;
        let drive = tokio::spawn(async move {
            session
                .drive(socket, tokio::time::Instant::now() + HELLO_TIMEOUT)
                .await
        });
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), events_rx.recv())
                .await
                .expect("READY within 5 s");
            match event {
                Some(Event::Dispatch { name, .. }) if name == "READY" => break,
                Some(_) => {}
                None => panic!("the session ended before READY"),
            }
        }
        (drive, commands_tx)
    }

    #[test]
    fn a_dispatch_hands_on_the_parsed_tree_and_not_a_copy() {
        let mut payload = json!({"op": 0, "t": "READY", "d": {"guilds": ["1", "2"]}});
        let parsed = payload["d"]["guilds"].as_array().unwrap().as_ptr();
        let data = take_data(&mut payload);
        assert_eq!(data["guilds"].as_array().unwrap().as_ptr(), parsed);
        assert_eq!(payload["d"], Value::Null);
        assert_eq!(take_data(&mut json!({"op": 0})), Value::Null);
    }

    #[tokio::test]
    async fn ready_sends_a_heartbeat_at_once() {
        let (url, mut seen) = fake_gateway(Reply::Ack).await;
        let (drive, commands) = ready_on(url).await;
        assert_eq!(next_seen(&mut seen).await, Some(Seen::Heartbeat));
        commands.send(Command::Shutdown).unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), drive)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next, Next::Stop);
    }

    #[tokio::test]
    async fn a_probe_that_reads_nothing_closes_the_socket_to_resume() {
        let (url, mut seen) = fake_gateway(Reply::Nothing).await;
        let (drive, commands) = ready_on(url).await;
        // The heartbeat after READY.
        assert_eq!(next_seen(&mut seen).await, Some(Seen::Heartbeat));
        commands
            .send(Command::Expedite(Duration::from_millis(500)))
            .unwrap();
        assert_eq!(next_seen(&mut seen).await, Some(Seen::Heartbeat));
        let next = tokio::time::timeout(Duration::from_secs(5), drive)
            .await
            .expect("the deadline closes the socket")
            .unwrap();
        assert_eq!(next, Next::Reconnect);
        assert_eq!(next_seen(&mut seen).await, Some(Seen::Closed(CLOSE_RECONNECT)));
    }

    /// The socket stays open past a probe's deadline when the probe heartbeat is answered with `reply`.
    async fn a_probe_answered_with(reply: Reply) {
        let (url, mut seen) = fake_gateway(reply).await;
        let (drive, commands) = ready_on(url).await;
        assert_eq!(next_seen(&mut seen).await, Some(Seen::Heartbeat));
        commands
            .send(Command::Expedite(Duration::from_millis(500)))
            .unwrap();
        assert_eq!(next_seen(&mut seen).await, Some(Seen::Heartbeat));
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        assert!(!drive.is_finished(), "the socket stays open past the deadline");
        commands.send(Command::Shutdown).unwrap();
        let next = tokio::time::timeout(Duration::from_secs(5), drive)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(next, Next::Stop);
        assert_eq!(next_seen(&mut seen).await, Some(Seen::Closed(1000)));
    }

    #[tokio::test]
    async fn an_acknowledged_probe_keeps_the_socket() {
        a_probe_answered_with(Reply::Ack).await;
    }

    #[tokio::test]
    async fn a_probe_on_a_socket_still_reading_keeps_it_without_an_ack() {
        a_probe_answered_with(Reply::Dispatch).await;
    }

    #[test]
    fn a_minute_counts_frames_gaps_and_heartbeats() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut pulse = Pulse::default();
        pulse.frame(at(0), true);
        // An ACK with no heartbeat out is not a round trip.
        pulse.ack(at(500));
        pulse.heartbeat_sent(at(1_000), true);
        pulse.frame(at(1_050), false);
        pulse.ack(at(1_050));
        pulse.frame(at(26_050), true);
        pulse.heartbeat_sent(at(42_000), false);
        pulse.frame(at(42_150), false);
        pulse.ack(at(42_150));
        pulse.timer_fired(Duration::from_millis(30));
        pulse.timer_fired(Duration::from_millis(5));
        let report = pulse.roll(at(50_000));
        assert_eq!(report.counts.frames, 4);
        assert_eq!(report.counts.dispatches, 2);
        assert_eq!(report.counts.longest_gap, Duration::from_secs(25));
        // Under an interval and its margin: an idle session's ACKs come this far apart.
        assert!(!report.stalled());
        assert_eq!(
            report.to_string(),
            "frames=4 dispatches=2 longest_gap=25.0s ack_rtt_max=150ms ack_rtt_avg=100ms heartbeat_late_max=30ms \
             qos_active=false"
        );
        // The next minute starts from nothing but the silence still running.
        let quiet = pulse.roll(at(112_150));
        assert_eq!(quiet.counts.frames, 0);
        assert_eq!(quiet.counts.longest_gap, Duration::from_secs(70));
        assert!(quiet.stalled());
        assert!(!quiet.held(), "a stall is not a held minute");
        assert_eq!(
            quiet.to_string(),
            "frames=0 dispatches=0 longest_gap=70.0s ack_rtt_max=0ms ack_rtt_avg=0ms heartbeat_late_max=0ms \
             qos_active=false"
        );
    }

    #[test]
    fn a_silence_across_the_minute_is_measured_whole() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut pulse = Pulse {
            interval: Some(Duration::from_millis(41_250)),
            ..Pulse::default()
        };
        assert_eq!(pulse.roll(at(0)).qos_active, None);
        pulse.frame(at(0), false);
        let first = pulse.roll(at(18_000));
        assert_eq!(first.counts.longest_gap, Duration::from_secs(18));
        assert!(!first.stalled());
        // ACKs an interval apart are not a stall.
        pulse.frame(at(41_250), false);
        let second = pulse.roll(at(60_000));
        assert_eq!(second.counts.longest_gap, Duration::from_millis(41_250));
        assert!(!second.stalled());
        // Nothing for 52 s across the next minute's start is.
        pulse.frame(at(93_250), false);
        let third = pulse.roll(at(120_000));
        assert_eq!(third.counts.longest_gap, Duration::from_secs(52));
        assert!(third.stalled());
    }

    #[test]
    fn a_minute_without_events_after_a_busy_one_is_held() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut pulse = Pulse::default();
        for n in 0..BUSY_MINUTE {
            pulse.frame(at(u64::from(n) * 1_000), true);
        }
        pulse.frame(at(50_000), false);
        assert!(!pulse.roll(at(60_000)).held());
        // Only ACKs the next minute, none of them late: the socket answers but delivers nothing.
        pulse.frame(at(80_000), false);
        pulse.frame(at(110_000), false);
        let held = pulse.roll(at(120_000));
        assert!(!held.stalled());
        assert_eq!(held.previous_dispatches, BUSY_MINUTE);
        assert!(held.held());
        // A quiet minute after a quiet one is just quiet.
        pulse.frame(at(150_000), false);
        assert!(!pulse.roll(at(180_000)).held());
        // A quiet minute after a light one is not held either.
        for n in 0..BUSY_MINUTE - 1 {
            pulse.frame(at(180_000 + u64::from(n) * 1_000), true);
        }
        pulse.frame(at(230_000), false);
        pulse.roll(at(240_000));
        pulse.frame(at(260_000), false);
        pulse.frame(at(290_000), false);
        let light = pulse.roll(at(300_000));
        assert!(!light.stalled());
        assert!(!light.held());
    }

    #[test]
    fn shutdown_has_nothing_to_leave_when_no_call_is_open() {
        assert!(voice_leave(None).is_none());
    }

    #[test]
    fn url_matches_the_recorded_connection() {
        assert_eq!(
            gateway_url("wss://gateway-us-east1-d.discord.gg/"),
            "wss://gateway-us-east1-d.discord.gg/?encoding=etf&v=9&compress=zstd-stream"
        );
        assert_eq!(
            gateway_url_for(
                "wss://gateway-us-east1-d.discord.gg/",
                true,
                Compression::ZstdStream
            ),
            "wss://gateway-us-east1-d.discord.gg/?encoding=json&v=9&compress=zstd-stream"
        );
        assert_eq!(
            gateway_url_for(
                "wss://gateway-us-east1-d.discord.gg/",
                false,
                Compression::ZlibStream
            ),
            "wss://gateway-us-east1-d.discord.gg/?encoding=etf&v=9&compress=zlib-stream"
        );
        assert_eq!(
            gateway_url_for(
                "wss://gateway-us-east1-d.discord.gg/",
                true,
                Compression::ZlibStream
            ),
            "wss://gateway-us-east1-d.discord.gg/?encoding=json&v=9&compress=zlib-stream"
        );
    }

    #[test]
    fn zstd_failure_switches_session_to_zlib_stream_once() {
        let (events, _rx) = mpsc::unbounded_channel();
        let (_tx, commands) = mpsc::unbounded_channel();
        let mut session = test_session(events, commands);
        session.seq = 4;
        let err = std::io::Error::new(std::io::ErrorKind::InvalidData, "corrupt zstd frame");
        assert_eq!(session.on_decompression_error(&err), Next::ReconnectNow);
        assert_eq!(session.compression, Compression::ZlibStream);
        // Subsequent zlib-stream errors stay on zlib-stream and use normal backoff reconnect.
        let zlib_err = std::io::Error::new(std::io::ErrorKind::InvalidData, "corrupt zlib frame");
        assert_eq!(session.on_decompression_error(&zlib_err), Next::Reconnect);
        assert_eq!(session.compression, Compression::ZlibStream);
        // Session reset preserves the fallback compression mode for the session lifetime.
        session.reset();
        assert_eq!(session.compression, Compression::ZlibStream);
    }

    #[test]
    fn pre_identify_queue_preserves_order_and_caps_at_limit() {
        let mut queue = VecDeque::new();
        for index in 0..(MAX_PENDING_SENDS + 5) {
            enqueue_pending_send(&mut queue, Op::GuildSubscriptions, json!({"n": index}));
        }
        assert_eq!(queue.len(), MAX_PENDING_SENDS);
        assert_eq!(queue.front().unwrap().1["n"], json!(5));
        assert_eq!(queue.back().unwrap().1["n"], json!(MAX_PENDING_SENDS + 4));
    }
}
