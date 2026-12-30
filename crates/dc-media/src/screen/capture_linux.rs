//! Linux capture. Where the desktop has no ScreenCast portal on X11, [`super::x11`] reads the screen instead; everywhere
//! else the portal's picker chooses the screen or window, and GStreamer's `pipewiresrc` reads the
//! approved PipeWire stream and converts it to tightly packed BGRA for the share's encoder. The capture side of
//! Serein's `screen/linux.rs` and `screen/gstreamer.rs` (`crates/discord-voice`, MIT OR Apache-2.0) in its copy-based
//! (software) mode, without its encoders: this crate encodes the frames itself.

use super::SourceId;
use super::gst_diag::{self, GstInitTracker};
use super::portal::{self, Portal};
use super::x11;
use super::worker::{ClosePolicy, SourceState, classify_source_state};
use crate::{Error, Result};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as app;
use gstreamer_video::{self as video, VideoFrameExt as _};
use std::os::fd::AsRawFd as _;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

/// The largest picture a stream may hand over: 8K BGRA.
const MAX_SOURCE_BYTES: usize = 7680 * 4320 * 4;
/// `pipewiresrc` repeats the last picture of a still source each second (`keepalive-time`), so a source silent for
/// longer than this has stopped.
const STALE: Duration = Duration::from_secs(5);
const UNAVAILABLE: &str =
    "Screen capture needs GStreamer with its PipeWire plugin (gst-plugin-pipewire)";
const NOT_PLAYING: &str = "The desktop's PipeWire stream did not start";
/// When a `gst::init()` still running is first written to the log.
const INIT_REPORT: Duration = Duration::from_secs(5);

/// A captured picture: tightly packed BGRA, alpha ignored.
pub(crate) struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// When the stream handed the picture over: its RTP timestamp.
    pub at: Instant,
    /// Linux PipeWire capture delivers SDR BGRA frames.
    pub hdr: bool,
}

/// What the worker may try when a source stops delivering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stale {
    /// Check that the stream is still there.
    Repaint,
    /// The same, later.
    Reset,
}

/// The step due after `since_fresh` without a new frame when `taken` steps have already been taken.
pub(crate) fn stale_step(since_fresh: Duration, taken: u32) -> Option<Stale> {
    if since_fresh < STALE.saturating_mul(taken.saturating_add(1)) {
        return None;
    }
    Some(if taken == 0 {
        Stale::Repaint
    } else {
        Stale::Reset
    })
}

/// Ids at or above this name a source the desktop's picker already chose ([`pick`]); below it, a picker card.
const PICKED: u64 = 1 << 40;

/// A preview and the running share may refer to different portal sessions
/// while Change Stream is open. The running share alone owns its approval.
/// Cancelling the new choice must leave the old one available for a restart.
struct Picks {
    pending: Option<Arc<StreamPick>>,
    live: std::sync::Weak<StreamPick>,
}

static PICKS: Mutex<Picks> = Mutex::new(Picks {
    pending: None,
    live: std::sync::Weak::new(),
});

static GST_INIT: GstInitTracker = GstInitTracker::new();

/// Writes to the log while `gst::init()` runs long, until the returned sender is dropped.
fn watch_gst_init() -> mpsc::Sender<()> {
    let (running, ended) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("dc-media-gst-init".into())
        .spawn(move || {
            gst_diag::report_while_running(&ended, INIT_REPORT, |elapsed| {
                tracing::warn!(
                    elapsed_ms = elapsed.as_millis() as u64,
                    "linux screen capture still initializing gstreamer"
                );
            });
        });
    running
}

/// Keep this with the running share, including across quality changes.
pub struct StreamPick {
    id: SourceId,
    selection: Option<Arc<Selection>>,
}

impl std::fmt::Debug for StreamPick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("StreamPick").field(&self.id).finish()
    }
}

impl Drop for StreamPick {
    fn drop(&mut self) {
        // The picker and the last stream owner can both go away on the UI
        // thread. Joining GStreamer's threads must not stall that window.
        if let Some(selection) = self.selection.take() {
            let _ = std::thread::Builder::new()
                .name("dc-media-pick-close".into())
                .spawn(move || drop(selection));
        }
    }
}

/// Shows the desktop's picker for a window, or for a screen, and keeps what was chosen; returns its id. Blocks until
/// the user answers; `cancel` closes a picker still open.
pub(crate) fn pick(window: bool, cancel: &AtomicBool) -> Result<SourceId> {
    static NEXT: AtomicU64 = AtomicU64::new(PICKED);
    let types = if window {
        portal::WINDOW
    } else {
        portal::MONITOR
    };
    // The cursor is drawn into the picture when the portal can; a share without it is not offered.
    let portal = zbus::block_on(Portal::open(types, true, cancel)).map_err(portal_error)?;
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let id = if window {
        SourceId::Window(number)
    } else {
        SourceId::Display(number)
    };
    let mut picks = PICKS.lock().unwrap_or_else(|e| e.into_inner());
    if cancel.load(Ordering::Acquire) {
        return Err(portal_error(portal::CANCELLED));
    }
    picks.pending = Some(Arc::new(StreamPick {
        id,
        selection: Some(Selection::new(portal)),
    }));
    Ok(id)
}

/// Transfer exactly this pending selection to the stream. A later pick
/// stays independent. The registry keeps no strong reference to the stream.
pub fn claim_pick(source: SourceId) -> Option<Arc<StreamPick>> {
    let mut picks = PICKS.lock().unwrap_or_else(|e| e.into_inner());
    let chosen = picks.pending.take_if(|p| p.id == source)?;
    picks.live = Arc::downgrade(&chosen);
    Some(chosen)
}

pub(crate) fn forget_pick() {
    PICKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pending
        .take();
}

pub(crate) fn discard_pick(source: SourceId) {
    PICKS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pending
        .take_if(|p| p.id == source);
}

pub(crate) fn is_picked(source: SourceId) -> bool {
    picked(source).is_some()
}

fn picked(source: SourceId) -> Option<Arc<Selection>> {
    let picks = PICKS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pending) = &picks.pending
        && pending.id == source
    {
        return pending.selection.clone();
    }
    let live = picks.live.upgrade()?;
    if live.id == source {
        live.selection.clone()
    } else {
        None
    }
}

pub(super) fn dimensions(source: SourceId) -> Option<(u32, u32)> {
    if read_directly(source) {
        return x11::dimensions(source);
    }
    let selected = picked(source)?;
    // Never wait on portal startup on the UI thread.
    let stream = selected.stream.try_lock().ok()?;
    let caps = stream.as_ref()?.sink_pad.current_caps()?;
    let info = video::VideoInfo::from_caps(&caps).ok()?;
    Some((info.width(), info.height()))
}

/// Whether `source` is a monitor or window of the X server that this app reads itself: it is looked at on a clock,
/// where the portal's stream hands over each new picture.
pub(super) fn read_directly(source: SourceId) -> bool {
    let (SourceId::Window(number) | SourceId::Display(number)) = source;
    number < PICKED && x11::known_in_use()
}

fn portal_error(error: &'static str) -> Error {
    if error == portal::CANCELLED {
        Error::failed(error)
    } else {
        Error::unavailable(error)
    }
}

/// Keep the PipeWire connection for this selection. Disconnecting the node
/// after every thumbnail can leave the next consumer with only a black frame
/// or no buffers on wlroots. The portal still owns the selection's lifetime.
struct Selection {
    stream: Mutex<Option<Stream>>,
    portal: Mutex<Portal>,
}

impl Selection {
    fn new(portal: Portal) -> Arc<Self> {
        Arc::new(Self {
            stream: Mutex::new(None),
            portal: Mutex::new(portal),
        })
    }

    fn subscribe(&self, reader: Reader, cancel: &AtomicBool) -> Result<Arc<Mutex<Readers>>> {
        let mut stream = self.stream.lock().unwrap_or_else(|e| e.into_inner());
        if cancel.load(Ordering::Acquire) {
            return Err(portal_error(portal::CANCELLED));
        }
        if let Some(live) = stream.as_ref() {
            let mut readers = live.readers.lock().unwrap_or_else(|e| e.into_inner());
            if !readers.closed {
                readers.list.push(reader);
                let count = readers.list.len();
                drop(readers);
                tracing::debug!(reused = true, readers = count, "linux screen capture subscribed");
                return Ok(live.readers.clone());
            }
        }
        // Only a failed pipeline needs a new connection to the approved node.
        let replaced_closed = stream.is_some();
        *stream = None;
        let readers = Arc::new(Mutex::new(Readers {
            list: vec![reader],
            closed: false,
        }));
        let opening = Instant::now();
        let opened = Stream::open(&self.portal, readers.clone(), cancel).inspect_err(|error| {
            // The picker's preview drops this error, so it is written here.
            if !cancel.load(Ordering::Acquire) {
                tracing::warn!(
                    elapsed_ms = opening.elapsed().as_millis() as u64,
                    replaced_closed,
                    %error,
                    "linux screen capture stream did not open"
                );
            }
        })?;
        *stream = Some(opened);
        tracing::debug!(
            reused = false,
            replaced_closed,
            "linux screen capture subscribed"
        );
        Ok(readers)
    }
}

/// Why copying an `appsink` sample into a tightly packed BGRA [`Frame`] failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyError {
    MissingCaps,
    InvalidCaps,
    UnexpectedFormat,
    MissingBuffer,
    MapFailed,
    InvalidDimensions,
    InvalidStride,
    PlaneDataFailed,
    PlaneTruncated,
}

impl CopyError {
    fn label(self) -> &'static str {
        match self {
            Self::MissingCaps => "missing_caps",
            Self::InvalidCaps => "invalid_caps",
            Self::UnexpectedFormat => "unexpected_format",
            Self::MissingBuffer => "missing_buffer",
            Self::MapFailed => "map_failed",
            Self::InvalidDimensions => "invalid_dimensions",
            Self::InvalidStride => "invalid_stride",
            Self::PlaneDataFailed => "plane_data_failed",
            Self::PlaneTruncated => "plane_truncated",
        }
    }
}

/// Outcome of polling subscribed readers before pixel conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AdmitOutcome {
    Admitted { readers: usize, admitted: usize },
    NoConsumer,
    NotWanted { readers: usize },
}

impl AdmitOutcome {
    fn allowed(self) -> bool {
        matches!(self, Self::Admitted { .. })
    }

    fn label(self) -> &'static str {
        match self {
            Self::Admitted { .. } => "admitted",
            Self::NoConsumer => "no_consumer",
            Self::NotWanted { .. } => "not_wanted",
        }
    }
}

/// Outcome of dispatching a converted `appsink` sample to admitted readers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SendOutcome {
    Delivered {
        delivered: usize,
        width: u32,
        height: u32,
    },
    CopyFailed {
        reason: CopyError,
    },
    NoConsumer {
        readers: usize,
    },
}

/// One-shot diagnostic latches per [`Stream`], emitted outside the reader mutex.
#[derive(Default)]
struct StreamTrace {
    buffer_arrived: AtomicBool,
    buffer_admitted: AtomicBool,
    buffer_no_consumer: AtomicBool,
    buffer_not_wanted: AtomicBool,
    sample_arrived: AtomicBool,
    frame_delivered: AtomicBool,
    copy_failed: AtomicBool,
    sample_no_consumer: AtomicBool,
}

impl StreamTrace {
    fn claim(flag: &AtomicBool) -> bool {
        !flag.load(Ordering::Relaxed) && !flag.swap(true, Ordering::Relaxed)
    }

    fn record_buffer(&self, outcome: AdmitOutcome) -> (bool, bool) {
        let first_buffer = Self::claim(&self.buffer_arrived);
        let first_outcome = match outcome {
            AdmitOutcome::Admitted { .. } => Self::claim(&self.buffer_admitted),
            AdmitOutcome::NoConsumer => Self::claim(&self.buffer_no_consumer),
            AdmitOutcome::NotWanted { .. } => Self::claim(&self.buffer_not_wanted),
        };
        (first_buffer, first_outcome)
    }

    fn note_buffer(&self, outcome: AdmitOutcome) {
        let (first_buffer, first_outcome) = self.record_buffer(outcome);
        if first_buffer {
            tracing::debug!(
                outcome = outcome.label(),
                "linux screen capture first buffer arrived"
            );
        }
        if first_outcome {
            match outcome {
                AdmitOutcome::Admitted { readers, admitted } => {
                    tracing::debug!(readers, admitted, "linux screen capture first buffer admitted");
                }
                AdmitOutcome::NoConsumer => {
                    tracing::debug!("linux screen capture buffer dropped: no consumer");
                }
                AdmitOutcome::NotWanted { readers } => {
                    tracing::debug!(readers, "linux screen capture buffer dropped: not wanted");
                }
            }
        }
    }

    fn record_sample(&self) -> bool {
        Self::claim(&self.sample_arrived)
    }

    fn note_sample(&self, sample: &gst::Sample) {
        if !self.record_sample() {
            return;
        }
        match sample.caps().and_then(|caps| video::VideoInfo::from_caps(caps).ok()) {
            Some(info) => tracing::debug!(
                width = info.width(),
                height = info.height(),
                format = ?info.format(),
                "linux screen capture first sample arrived"
            ),
            None => tracing::debug!(
                caps_present = sample.caps().is_some(),
                "linux screen capture first sample arrived"
            ),
        }
    }

    fn record_send(&self, outcome: SendOutcome) -> bool {
        match outcome {
            SendOutcome::Delivered { .. } => Self::claim(&self.frame_delivered),
            SendOutcome::CopyFailed { .. } => Self::claim(&self.copy_failed),
            SendOutcome::NoConsumer { .. } => Self::claim(&self.sample_no_consumer),
        }
    }

    fn note_send(&self, outcome: SendOutcome) {
        if !self.record_send(outcome) {
            return;
        }
        match outcome {
            SendOutcome::Delivered {
                delivered,
                width,
                height,
            } => tracing::info!(
                delivered,
                width,
                height,
                "linux screen capture first frame delivered"
            ),
            SendOutcome::CopyFailed { reason } => tracing::warn!(
                reason = reason.label(),
                "linux screen capture frame copy failed"
            ),
            SendOutcome::NoConsumer { readers } => tracing::debug!(
                readers,
                "linux screen capture sample dropped: no consumer"
            ),
        }
    }
}

/// The preview can be finishing just as the encoder starts. Only readers
/// that accepted this particular buffer may receive it after conversion.
struct Reader {
    id: u64,
    want: Box<dyn Fn() -> bool + Send>,
    deliver: Box<dyn FnMut(Frame) + Send>,
    on_closed: Box<dyn Fn() + Send>,
    admitted: bool,
}

#[derive(Default)]
struct Readers {
    list: Vec<Reader>,
    closed: bool,
}

impl Readers {
    fn admit(&mut self) -> AdmitOutcome {
        if self.list.is_empty() {
            return AdmitOutcome::NoConsumer;
        }
        let mut admitted = 0usize;
        for reader in &mut self.list {
            reader.admitted = (reader.want)();
            admitted += usize::from(reader.admitted);
        }
        if admitted > 0 {
            AdmitOutcome::Admitted {
                readers: self.list.len(),
                admitted,
            }
        } else {
            AdmitOutcome::NotWanted {
                readers: self.list.len(),
            }
        }
    }

    fn send(
        &mut self,
        mut picture: impl FnMut() -> std::result::Result<Frame, CopyError>,
    ) -> SendOutcome {
        let mut delivered = 0usize;
        let mut size = None;
        let mut copy_error = None;
        for reader in &mut self.list {
            if std::mem::take(&mut reader.admitted) {
                match picture() {
                    Ok(frame) => {
                        size.get_or_insert((frame.width, frame.height));
                        delivered += 1;
                        (reader.deliver)(frame);
                    }
                    Err(reason) => {
                        copy_error.get_or_insert(reason);
                    }
                }
            }
        }
        if let Some((width, height)) = size {
            SendOutcome::Delivered {
                delivered,
                width,
                height,
            }
        } else if let Some(reason) = copy_error {
            SendOutcome::CopyFailed { reason }
        } else {
            SendOutcome::NoConsumer {
                readers: self.list.len(),
            }
        }
    }

    fn remove(&mut self, id: u64) {
        self.list.retain(|reader| reader.id != id);
    }

    fn close(&mut self) {
        self.closed = true;
        for reader in self.list.drain(..) {
            (reader.on_closed)();
        }
    }
}

struct Stream {
    pipeline: gst::Pipeline,
    sink_pad: gst::Pad,
    readers: Arc<Mutex<Readers>>,
    /// Closed only after the streaming threads stop.
    _remote: zbus::zvariant::OwnedFd,
}

pub(crate) enum Capture {
    Portal(PortalCapture),
    X11(x11::Capture),
}

impl Capture {
    /// Starts reading `source`: a monitor or window of the X server where this app reads it itself, else through the
    /// portal ([`PortalCapture::start`]). `want` is asked before each picture is copied, so a picture the consumer
    /// would drop costs no copy.
    pub(crate) fn start(
        source: SourceId,
        cursor: bool,
        fps: u32,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let (SourceId::Window(number) | SourceId::Display(number)) = source;
        if number < PICKED && x11::in_use() {
            return x11::Capture::start(source, cursor, fps, want, deliver, on_closed)
                .map(Self::X11);
        }
        PortalCapture::start(source, cursor, cancel, want, deliver, on_closed).map(Self::Portal)
    }

    pub(crate) fn hdr_capable(&self) -> bool {
        false
    }

    pub(crate) fn pump_events(&self) {}

    pub(crate) fn source_state(&mut self, stop_requested: bool) -> SourceState {
        let ended = match self {
            Self::Portal(capture) => capture.note_end(stop_requested),
            Self::X11(capture) => capture.ended(stop_requested),
        };
        classify_source_state(
            stop_requested,
            ended,
            false,
            ClosePolicy {
                close_confirms_gone: true,
                poll_source_while_open: false,
            },
            None,
        )
    }

    /// A stream that stopped delivering has nothing to repaint: it is alive as long as its source is.
    pub(crate) fn refresh(&self, step: Stale) -> bool {
        let _ = step;
        match self {
            Self::Portal(capture) => capture.is_source_alive(),
            Self::X11(capture) => capture.is_source_alive(),
        }
    }
}

pub(crate) struct PortalCapture {
    id: u64,
    readers: Arc<Mutex<Readers>>,
    selection: Arc<Selection>,
    end_logged: bool,
}

/// Why a capture ended by itself, for the log. A desktop that ends the session takes the stream down with it, so the
/// session is named first; what the pipeline reported is logged as it happens.
fn end_reason(pipeline_closed: bool, session_closed: bool) -> Option<&'static str> {
    if session_closed {
        Some("portal_session_closed")
    } else if pipeline_closed {
        Some("pipeline_ended")
    } else {
        None
    }
}

impl Drop for PortalCapture {
    fn drop(&mut self) {
        // Retire the callback before a replacement worker can start. An idle
        // selection drops buffers before conversion and retains no client.
        self.readers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.id);
    }
}

impl PortalCapture {
    /// Shows the desktop's picker for `source` (a window for [`SourceId::Window`], a screen for
    /// [`SourceId::Display`]) and starts reading what was chosen. `want` is asked before each picture is copied, so a
    /// picture the consumer would drop costs no copy; `deliver` runs on GStreamer's streaming thread. `cancel` closes
    /// a picker that is still open.
    fn start(
        source: SourceId,
        cursor: bool,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let (types, kind) = match source {
            SourceId::Window(_) => (portal::WINDOW, "window"),
            SourceId::Display(_) => (portal::MONITOR, "display"),
        };
        let picked_source = matches!(
            source,
            SourceId::Window(number) | SourceId::Display(number) if number >= PICKED
        );
        let gst_prior = GST_INIT.begin();
        tracing::debug!(
            source = kind,
            picked = picked_source,
            gst = gst_prior.label(),
            "linux screen capture starting"
        );
        if gst_diag::should_log_env(gst_prior) {
            let env = gst_diag::GstEnvSummary::from_process();
            tracing::debug!(
                gst_version = %gst::version_string(),
                appimage = env.appimage,
                appdir = env.appdir,
                scanner = env.scanner.label(),
                plugin_system_path = env.plugin_system_path.label(),
                plugin_path = env.plugin_path.label(),
                registry = env.registry.label(),
                registry_fork = env.registry_fork.label(),
                registry_update = env.registry_update.label(),
                "linux screen capture initializing gstreamer"
            );
        }
        let gst_started = Instant::now();
        let running = gst_diag::should_watch(gst_prior).then(watch_gst_init);
        let initialized = gst::init();
        drop(running);
        match initialized {
            Ok(()) => {
                GST_INIT.finish(true);
                let elapsed_ms = gst_started.elapsed().as_millis() as u64;
                if gst_diag::should_log_ready(gst_prior, elapsed_ms) {
                    tracing::debug!(
                        elapsed_ms,
                        prior = gst_prior.label(),
                        "linux screen capture gstreamer ready"
                    );
                }
            }
            Err(_) => {
                GST_INIT.finish(false);
                let elapsed_ms = gst_started.elapsed().as_millis() as u64;
                tracing::warn!(
                    elapsed_ms,
                    prior = gst_prior.label(),
                    "linux screen capture gstreamer init failed"
                );
                return Err(Error::unavailable(UNAVAILABLE));
            }
        }
        let selection = if picked_source {
            picked(source).ok_or(Error::unavailable("The chosen window or screen is gone"))?
        } else {
            Selection::new(
                zbus::block_on(Portal::open(types, cursor, cancel)).map_err(portal_error)?,
            )
        };
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let readers = selection.subscribe(
            Reader {
                id,
                want: Box::new(want),
                deliver: Box::new(deliver),
                on_closed: Box::new(on_closed),
                admitted: false,
            },
            cancel,
        )?;
        Ok(Self {
            id,
            readers,
            selection,
            end_logged: false,
        })
    }

    /// Whether the stream still runs: the desktop did not end the session and the pipeline did not fail.
    fn is_source_alive(&self) -> bool {
        self.ended().is_none()
    }

    fn ended(&self) -> Option<&'static str> {
        let pipeline_closed = self
            .readers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed;
        let session_closed = self
            .selection
            .portal
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_closed();
        end_reason(pipeline_closed, session_closed)
    }

    /// Whether the stream ended, written to the log once when it did so by itself.
    fn note_end(&mut self, stop_requested: bool) -> bool {
        let ended = self.ended();
        if let Some(reason) = ended
            && !stop_requested
            && !self.end_logged
        {
            self.end_logged = true;
            tracing::warn!(reason, "linux screen capture ended by itself");
        }
        ended.is_some()
    }
}

impl Stream {
    fn open(
        portal: &Mutex<Portal>,
        readers: Arc<Mutex<Readers>>,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        tracing::debug!("linux screen capture opening pipewire remote");
        let (remote, node_id, pipewire_serial) = {
            let portal = portal.lock().unwrap_or_else(|e| e.into_inner());
            let remote = zbus::block_on(portal.open_remote(cancel)).map_err(portal_error)?;
            (remote, portal.node_id, portal.pipewire_serial)
        };

        let pipewire = gst::ElementFactory::make("pipewiresrc")
            .build()
            .map_err(|_| Error::unavailable(UNAVAILABLE))?;
        pipewire.set_property("fd", remote.as_raw_fd());
        let uses_serial = match pipewire_serial
            .filter(|_| pipewire.find_property("target-object").is_some())
        {
            Some(serial) => {
                pipewire.set_property("target-object", serial.to_string());
                true
            }
            None => {
                pipewire.set_property("path", node_id.to_string());
                false
            }
        };
        tracing::debug!(uses_serial, "linux screen capture pipewire remote opened");
        pipewire.set_property("do-timestamp", true);
        // A still desktop delivers nothing; one repeat a second keeps the stale check quiet.
        pipewire.set_property("keepalive-time", 1000i32);
        // pipewiresrc retains the last frame for keepalive. With only two
        // buffers a portal can run out while the next picture is in flight.
        pipewire.set_property("min-buffers", 3i32);
        pipewire.set_property("max-buffers", 4i32);

        let trace = Arc::new(StreamTrace::default());
        let gate = readers.clone();
        let gate_trace = trace.clone();
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let gl_import = offers_only_dmabuf(&desktop) && gl_import_available();
        let convert = if gl_import { GL_IMPORT } else { "videoconvert" };
        let (bin, sink) = frame_bin(convert, move || {
            let outcome = gate.lock().unwrap_or_else(|e| e.into_inner()).admit();
            gate_trace.note_buffer(outcome);
            outcome.allowed()
        })?;
        let pipeline = gst::Pipeline::new();
        // pipewiresrc's clock does not advance on some portals, which would hold every live picture after the first.
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        pipeline
            .add_many([&pipewire, bin.upcast_ref()])
            .map_err(|_| Error::unavailable(UNAVAILABLE))?;
        pipewire
            .link(&bin)
            .map_err(|_| Error::unavailable(UNAVAILABLE))?;

        let bus = pipeline.bus().ok_or(Error::unavailable(UNAVAILABLE))?;
        bus.set_sync_handler({
            let readers = readers.clone();
            move |_, message| {
                let source = || message.src().map(|source| source.path_string());
                match message.view() {
                    gst::MessageView::Error(error) => {
                        tracing::warn!(
                            source = ?source(),
                            debug = ?error.debug(),
                            "screen capture failed: {}",
                            error.error()
                        );
                        readers.lock().unwrap_or_else(|e| e.into_inner()).close();
                    }
                    gst::MessageView::Eos(_) => {
                        tracing::warn!(source = ?source(), "screen capture ended: the stream closed");
                        readers.lock().unwrap_or_else(|e| e.into_inner()).close();
                    }
                    gst::MessageView::Warning(warning) => tracing::warn!(
                        source = ?source(),
                        debug = ?warning.debug(),
                        "screen capture warning: {}",
                        warning.error()
                    ),
                    _ => {}
                }
                gst::BusSyncReply::Drop
            }
        });

        let sink_pad = sink
            .static_pad("sink")
            .ok_or(Error::unavailable(UNAVAILABLE))?;
        let output = readers.clone();
        let output_trace = trace;
        sink.set_callbacks(
            app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    output_trace.note_sample(&sample);
                    let at = Instant::now();
                    let outcome = output
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .send(|| copy(&sample, at));
                    output_trace.note_send(outcome);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        // pipewiresrc waits here, up to 30 s, until the desktop's stream has agreed on a format and runs.
        tracing::debug!(uses_serial, gl_import, "linux screen capture pipeline starting");
        let state_change = crate::gst_state::play(&pipeline)
            .map_err(|_| Error::unavailable(NOT_PLAYING))?;
        tracing::info!(
            uses_serial,
            ?state_change,
            "linux screen capture pipeline playing"
        );
        Ok(Self {
            pipeline,
            readers,
            sink_pad,
            _remote: remote,
        })
    }
}

/// Reads pictures from GPU memory (or system memory) through OpenGL. `videoconvert` alone accepts system memory only.
const GL_IMPORT: &str = "glupload ! glcolorconvert ! gldownload ! videoconvert";

/// Whether the desktop offers its stream in GPU memory only: niri up to 26.04 marks the DMA-BUF modifier mandatory, so
/// a pipeline that reads system memory shares no format with it. The first pipeline has to fit, because the failed
/// stream takes no second one.
fn offers_only_dmabuf(desktop: &str) -> bool {
    desktop
        .split(':')
        .any(|name| name.eq_ignore_ascii_case("niri"))
}

fn gl_import_available() -> bool {
    ["glupload", "glcolorconvert", "gldownload"]
        .into_iter()
        .all(|element| gst::ElementFactory::find(element).is_some())
}

/// PipeWire can deliver a variable-rate stream (0/1) with no duration on
/// individual buffers. Passing that to videorate in drop-only mode aborts
/// the process on GStreamer 1.24. The worker's admission check already
/// paces frames on a monotonic clock. Run it once, before conversion.
fn frame_bin(
    convert: &str,
    want: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<(gst::Bin, app::AppSink)> {
    // Some portals send no pixel aspect. Prefer 1/1 over 1/2147483647.
    let description = format!(
        "capsfilter caps=\"video/x-raw(ANY),width=[1,7680],height=[1,4320],pixel-aspect-ratio={{1/1,[1/2147483647,2147483647/1]}}\" ! \
         queue name=pictures max-size-buffers=1 max-size-bytes={MAX_SOURCE_BYTES} max-size-time=0 leaky=downstream ! \
         {convert} ! video/x-raw,format=BGRx ! \
         appsink name=frames sync=false async=false max-buffers=1 drop=true enable-last-sample=false wait-on-eos=false"
    );
    let bin = gst::parse::bin_from_description(&description, true)
        .map_err(|_| Error::unavailable(UNAVAILABLE))?;
    let sink = bin
        .by_name("frames")
        .and_then(|sink| sink.downcast::<app::AppSink>().ok())
        .ok_or(Error::unavailable(UNAVAILABLE))?;
    let pictures = bin
        .by_name("pictures")
        .and_then(|queue| queue.static_pad("src"))
        .ok_or(Error::unavailable(UNAVAILABLE))?;
    pictures
        .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            if want() {
                gst::PadProbeReturn::Ok
            } else {
                gst::PadProbeReturn::Drop
            }
        })
        .ok_or(Error::unavailable(UNAVAILABLE))?;
    Ok((bin, sink))
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Joins the streaming threads before the remote and the portal session go.
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// The sample's picture, rows packed tight.
fn copy(sample: &gst::Sample, at: Instant) -> std::result::Result<Frame, CopyError> {
    let caps = sample.caps().ok_or(CopyError::MissingCaps)?;
    let info = video::VideoInfo::from_caps(caps).map_err(|_| CopyError::InvalidCaps)?;
    if info.format() != video::VideoFormat::Bgrx {
        return Err(CopyError::UnexpectedFormat);
    }
    let buffer = sample.buffer().ok_or(CopyError::MissingBuffer)?;
    let frame = video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)
        .map_err(|_| CopyError::MapFailed)?;
    let (width, height) = (info.width(), info.height());
    let row = (width as usize)
        .checked_mul(4)
        .ok_or(CopyError::InvalidDimensions)?;
    let bytes = row
        .checked_mul(height as usize)
        .ok_or(CopyError::InvalidDimensions)?;
    if width == 0 || height == 0 || bytes > MAX_SOURCE_BYTES {
        return Err(CopyError::InvalidDimensions);
    }
    let stride = usize::try_from(frame.plane_stride()[0]).map_err(|_| CopyError::InvalidStride)?;
    if stride < row {
        return Err(CopyError::InvalidStride);
    }
    let plane = frame.plane_data(0).map_err(|_| CopyError::PlaneDataFailed)?;
    let mut data = Vec::with_capacity(bytes);
    for y in 0..height as usize {
        let start = y
            .checked_mul(stride)
            .ok_or(CopyError::PlaneTruncated)?;
        let end = start.checked_add(row).ok_or(CopyError::PlaneTruncated)?;
        data.extend_from_slice(plane.get(start..end).ok_or(CopyError::PlaneTruncated)?);
    }
    Ok(Frame {
        width,
        height,
        data,
        at,
        hdr: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_preview_and_stream_only_receive_frames_they_requested() {
        let (events, recv) = std::sync::mpsc::channel();
        let reader = |id, allowed| {
            let output = events.clone();
            let closing = events.clone();
            Reader {
                id,
                want: Box::new(move || allowed),
                deliver: Box::new(move |_| output.send((id, "frame")).unwrap()),
                on_closed: Box::new(move || closing.send((id, "closed")).unwrap()),
                admitted: false,
            }
        };
        let picture = || {
            Ok(Frame {
                width: 1,
                height: 1,
                data: vec![0, 1, 2, 0],
                hdr: false,
                at: Instant::now(),
            })
        };
        let mut clients = Readers::default();
        assert_eq!(clients.admit(), AdmitOutcome::NoConsumer);
        clients.list.push(reader(1, true));
        assert_eq!(
            clients.admit(),
            AdmitOutcome::Admitted {
                readers: 1,
                admitted: 1,
            }
        );
        clients.list.push(reader(2, true));
        assert_eq!(
            clients.send(picture),
            SendOutcome::Delivered {
                delivered: 1,
                width: 1,
                height: 1,
            }
        );
        assert_eq!(recv.try_recv().unwrap(), (1, "frame"));
        assert!(recv.try_recv().is_err());
        clients.list.push(reader(3, false));
        assert_eq!(
            clients.admit(),
            AdmitOutcome::Admitted {
                readers: 3,
                admitted: 2,
            }
        );
        assert_eq!(
            clients.send(picture),
            SendOutcome::Delivered {
                delivered: 2,
                width: 1,
                height: 1,
            }
        );
        assert_eq!(
            recv.try_iter().collect::<Vec<_>>(),
            [(1, "frame"), (2, "frame")]
        );
        assert_eq!(
            clients.admit(),
            AdmitOutcome::Admitted {
                readers: 3,
                admitted: 2,
            }
        );
        clients.remove(1);
        assert_eq!(
            clients.send(picture),
            SendOutcome::Delivered {
                delivered: 1,
                width: 1,
                height: 1,
            }
        );
        assert_eq!(clients.send(picture), SendOutcome::NoConsumer { readers: 2 });
        assert_eq!(recv.try_iter().collect::<Vec<_>>(), [(2, "frame")]);
        assert_eq!(
            clients.admit(),
            AdmitOutcome::Admitted {
                readers: 2,
                admitted: 1,
            }
        );
        assert_eq!(
            clients.send(|| Err(CopyError::MapFailed)),
            SendOutcome::CopyFailed {
                reason: CopyError::MapFailed,
            }
        );
        clients.remove(2);
        assert_eq!(clients.admit(), AdmitOutcome::NotWanted { readers: 1 });
        clients.close();
        clients.close();
        assert!(clients.closed);
        assert_eq!(recv.try_iter().collect::<Vec<_>>(), [(3, "closed")]);
    }

    #[test]
    fn a_capture_that_ends_by_itself_names_what_ended_it() {
        assert_eq!(end_reason(false, false), None);
        assert_eq!(end_reason(true, false), Some("pipeline_ended"));
        assert_eq!(end_reason(false, true), Some("portal_session_closed"));
        assert_eq!(end_reason(true, true), Some("portal_session_closed"));
    }

    #[test]
    fn stream_trace_distinguishes_one_shot_buffer_sample_copy_and_delivery_states() {
        let trace = StreamTrace::default();
        assert_eq!(trace.record_buffer(AdmitOutcome::NoConsumer), (true, true));
        assert_eq!(trace.record_buffer(AdmitOutcome::NoConsumer), (false, false));
        assert_eq!(
            trace.record_buffer(AdmitOutcome::NotWanted { readers: 1 }),
            (false, true)
        );
        assert_eq!(
            trace.record_buffer(AdmitOutcome::NotWanted { readers: 1 }),
            (false, false)
        );
        assert_eq!(
            trace.record_buffer(AdmitOutcome::Admitted {
                readers: 1,
                admitted: 1,
            }),
            (false, true)
        );
        assert_eq!(
            trace.record_buffer(AdmitOutcome::Admitted {
                readers: 1,
                admitted: 1,
            }),
            (false, false)
        );

        assert!(trace.record_sample());
        assert!(!trace.record_sample());

        assert!(trace.record_send(SendOutcome::NoConsumer { readers: 0 }));
        assert!(!trace.record_send(SendOutcome::NoConsumer { readers: 0 }));
        assert!(trace.record_send(SendOutcome::CopyFailed {
            reason: CopyError::UnexpectedFormat,
        }));
        assert!(!trace.record_send(SendOutcome::CopyFailed {
            reason: CopyError::MapFailed,
        }));
        assert!(trace.record_send(SendOutcome::Delivered {
            delivered: 1,
            width: 1920,
            height: 1080,
        }));
        assert!(!trace.record_send(SendOutcome::Delivered {
            delivered: 1,
            width: 1920,
            height: 1080,
        }));
    }

    #[test]
    fn copy_reports_specific_errors_for_invalid_samples() {
        gst::init().unwrap();
        let now = Instant::now();

        let no_caps = gst::Sample::builder().build();
        assert_eq!(copy(&no_caps, now).err(), Some(CopyError::MissingCaps));

        let rgb_caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBx")
            .field("width", 2i32)
            .field("height", 2i32)
            .build();
        let wrong_format = gst::Sample::builder().caps(&rgb_caps).build();
        assert_eq!(
            copy(&wrong_format, now).err(),
            Some(CopyError::UnexpectedFormat)
        );

        let bgrx_caps = gst::Caps::builder("video/x-raw")
            .field("format", "BGRx")
            .field("width", 2i32)
            .field("height", 2i32)
            .build();
        let no_buffer = gst::Sample::builder().caps(&bgrx_caps).build();
        assert_eq!(copy(&no_buffer, now).err(), Some(CopyError::MissingBuffer));

        let short_buffer = gst::Buffer::from_slice(vec![0u8; 4]);
        let truncated = gst::Sample::builder()
            .caps(&bgrx_caps)
            .buffer(&short_buffer)
            .build();
        assert_eq!(copy(&truncated, now).err(), Some(CopyError::MapFailed));

        let valid_buffer = gst::Buffer::from_slice([10u8, 20, 30, 255].repeat(4));
        let valid = gst::Sample::builder()
            .caps(&bgrx_caps)
            .buffer(&valid_buffer)
            .build();
        let frame = copy(&valid, now).unwrap();
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(&frame.data[..4], &[10, 20, 30, 255]);
    }

    #[test]
    fn variable_rate_portal_frames_without_duration_obey_the_worker_gate() {
        gst::init().unwrap();
        let (sent, arrived) = std::sync::mpsc::channel();
        let paused = AtomicBool::new(true);
        let (bin, sink) = frame_bin("videoconvert", move || {
            let accept = !paused.swap(false, Ordering::Relaxed);
            let _ = sent.send(accept);
            accept
        })
        .unwrap();
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBx")
            .field("width", 2i32)
            .field("height", 2i32)
            .field("framerate", gst::Fraction::new(0, 1))
            .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
            .build();
        let source = app::AppSrc::builder()
            .caps(&caps)
            .format(gst::Format::Time)
            .is_live(true)
            .build();
        let pipeline = gst::Pipeline::new();
        pipeline
            .add_many([source.upcast_ref::<gst::Element>(), bin.upcast_ref()])
            .unwrap();
        source.link(&bin).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();

        // Wait until each picture has left the downstream-leaky queue.
        // Even a still frame can have neither a duration nor a successor.
        for (index, color) in [9u8, 47].into_iter().enumerate() {
            let mut frame = gst::Buffer::from_mut_slice([color, 31, 63, 255].repeat(4));
            frame
                .get_mut()
                .unwrap()
                .set_pts(gst::ClockTime::from_mseconds(index as u64 * 16));
            assert!(frame.duration().is_none());
            source.push_buffer(frame).unwrap();
            assert_eq!(
                arrived.recv_timeout(Duration::from_secs(3)).unwrap(),
                index == 1
            );
        }
        let sample = sink.try_pull_sample(gst::ClockTime::from_seconds(3));
        source.end_of_stream().unwrap();
        pipeline.set_state(gst::State::Null).unwrap();
        let frame = copy(&sample.expect("second picture"), Instant::now()).unwrap();
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(&frame.data[..3], &[63, 31, 47]);
        assert!(arrived.try_recv().is_err());
    }

    #[test]
    fn niri_streams_are_read_from_gpu_memory() {
        assert!(offers_only_dmabuf("niri"));
        assert!(offers_only_dmabuf("Niri:GNOME"));
        for desktop in ["", "GNOME", "KDE", "Hyprland", "niri-like"] {
            assert!(!offers_only_dmabuf(desktop), "{desktop}");
        }

        gst::init().unwrap();
        if gl_import_available() {
            assert!(frame_bin(GL_IMPORT, || true).is_ok());
        }
    }

    #[test]
    fn a_still_source_is_stale_only_well_after_its_keepalive() {
        assert_eq!(stale_step(Duration::from_secs(2), 0), None);
        assert_eq!(stale_step(STALE, 0), Some(Stale::Repaint));
        assert_eq!(stale_step(STALE, 1), None);
        assert_eq!(stale_step(STALE * 2, 1), Some(Stale::Reset));
    }
}
