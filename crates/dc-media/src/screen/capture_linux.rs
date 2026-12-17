//! Linux capture: the ScreenCast portal's picker chooses the screen or window, and GStreamer's `pipewiresrc` reads the
//! approved PipeWire stream and converts it to tightly packed BGRA for the share's encoder. The capture side of
//! Serein's `screen/linux.rs` and `screen/gstreamer.rs` (`crates/discord-voice`, MIT OR Apache-2.0) in its copy-based
//! (software) mode, without its encoders: this crate encodes the frames itself.

use super::SourceId;
use super::portal::{self, Portal};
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
};
use std::time::{Duration, Instant};

/// The largest picture a stream may hand over: 8K BGRA.
const MAX_SOURCE_BYTES: usize = 7680 * 4320 * 4;
/// `pipewiresrc` repeats the last picture of a still source each second (`keepalive-time`), so a source silent for
/// longer than this has stopped.
const STALE: Duration = Duration::from_secs(5);
const UNAVAILABLE: &str =
    "Screen capture needs GStreamer with its PipeWire plugin (gst-plugin-pipewire)";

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
    let selected = picked(source)?;
    // Never wait on portal startup on the UI thread.
    let stream = selected.stream.try_lock().ok()?;
    let caps = stream.as_ref()?.sink_pad.current_caps()?;
    let info = video::VideoInfo::from_caps(&caps).ok()?;
    Some((info.width(), info.height()))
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
                return Ok(live.readers.clone());
            }
        }
        // Only a failed pipeline needs a new connection to the approved node.
        *stream = None;
        let readers = Arc::new(Mutex::new(Readers {
            list: vec![reader],
            closed: false,
        }));
        *stream = Some(Stream::open(&self.portal, readers.clone(), cancel)?);
        Ok(readers)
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
    fn admit(&mut self) -> bool {
        let mut any = false;
        for reader in &mut self.list {
            reader.admitted = (reader.want)();
            any |= reader.admitted;
        }
        any
    }

    fn send(&mut self, mut picture: impl FnMut() -> Option<Frame>) {
        for reader in &mut self.list {
            if std::mem::take(&mut reader.admitted)
                && let Some(frame) = picture()
            {
                (reader.deliver)(frame);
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

pub(crate) struct Capture {
    id: u64,
    readers: Arc<Mutex<Readers>>,
    selection: Arc<Selection>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        // Retire the callback before a replacement worker can start. An idle
        // selection drops buffers before conversion and retains no client.
        self.readers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.id);
    }
}

impl Capture {
    pub(crate) fn hdr_capable(&self) -> bool {
        false
    }
    /// Shows the desktop's picker for `source` (a window for [`SourceId::Window`], a screen for
    /// [`SourceId::Display`]) and starts reading what was chosen. `want` is asked before each picture is copied, so a
    /// picture the consumer would drop costs no copy; `deliver` runs on GStreamer's streaming thread. `cancel` closes
    /// a picker that is still open.
    pub(crate) fn start(
        source: SourceId,
        cursor: bool,
        _fps: u32,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        gst::init().map_err(|_| Error::unavailable(UNAVAILABLE))?;
        let types = match source {
            SourceId::Window(_) => portal::WINDOW,
            SourceId::Display(_) => portal::MONITOR,
        };
        let selection = match source {
            SourceId::Window(number) | SourceId::Display(number) if number >= PICKED => {
                picked(source).ok_or(Error::unavailable("The chosen window or screen is gone"))?
            }
            _ => Selection::new(
                zbus::block_on(Portal::open(types, cursor, cancel)).map_err(portal_error)?,
            ),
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
        })
    }

    pub(crate) fn pump_events(&self) {}

    /// Whether the stream still runs: the desktop did not end the session and the pipeline did not fail.
    pub(crate) fn is_source_alive(&self) -> bool {
        !self
            .readers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
            && !self
                .selection
                .portal
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_closed()
    }

    pub(crate) fn source_state(&mut self, stop_requested: bool) -> SourceState {
        classify_source_state(
            stop_requested,
            !self.is_source_alive(),
            false,
            ClosePolicy {
                close_confirms_gone: true,
                poll_source_while_open: false,
            },
            None,
        )
    }

    /// A stream that stopped delivering has nothing to repaint: it is alive as long as its session is.
    pub(crate) fn refresh(&self, step: Stale) -> bool {
        let _ = step;
        self.is_source_alive()
    }
}

impl Stream {
    fn open(
        portal: &Mutex<Portal>,
        readers: Arc<Mutex<Readers>>,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        let (remote, node_id, pipewire_serial) = {
            let portal = portal.lock().unwrap_or_else(|e| e.into_inner());
            let remote = zbus::block_on(portal.open_remote(cancel)).map_err(portal_error)?;
            (remote, portal.node_id, portal.pipewire_serial)
        };

        let pipewire = gst::ElementFactory::make("pipewiresrc")
            .build()
            .map_err(|_| Error::unavailable(UNAVAILABLE))?;
        pipewire.set_property("fd", remote.as_raw_fd());
        match pipewire_serial.filter(|_| pipewire.find_property("target-object").is_some()) {
            Some(serial) => pipewire.set_property("target-object", serial.to_string()),
            None => pipewire.set_property("path", node_id.to_string()),
        }
        pipewire.set_property("do-timestamp", true);
        // A still desktop delivers nothing; one repeat a second keeps the stale check quiet.
        pipewire.set_property("keepalive-time", 1000i32);
        // pipewiresrc retains the last frame for keepalive. With only two
        // buffers a portal can run out while the next picture is in flight.
        pipewire.set_property("min-buffers", 3i32);
        pipewire.set_property("max-buffers", 4i32);

        let gate = readers.clone();
        let (bin, sink) =
            frame_bin(move || gate.lock().unwrap_or_else(|e| e.into_inner()).admit())?;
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
                if matches!(
                    message.view(),
                    gst::MessageView::Error(_) | gst::MessageView::Eos(_)
                ) {
                    readers.lock().unwrap_or_else(|e| e.into_inner()).close();
                }
                gst::BusSyncReply::Drop
            }
        });

        let sink_pad = sink
            .static_pad("sink")
            .ok_or(Error::unavailable(UNAVAILABLE))?;
        let output = readers.clone();
        sink.set_callbacks(
            app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let at = Instant::now();
                    output
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .send(|| copy(&sample, at));
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|_| Error::unavailable(UNAVAILABLE))?;
        Ok(Self {
            pipeline,
            readers,
            sink_pad,
            _remote: remote,
        })
    }
}

/// PipeWire can deliver a variable-rate stream (0/1) with no duration on
/// individual buffers. Passing that to videorate in drop-only mode aborts
/// the process on GStreamer 1.24. The worker's admission check already
/// paces frames on a monotonic clock. Run it once, before conversion.
fn frame_bin(want: impl Fn() -> bool + Send + Sync + 'static) -> Result<(gst::Bin, app::AppSink)> {
    // Some portals send no pixel aspect. Prefer 1/1 over 1/2147483647.
    let description = format!(
        "capsfilter caps=\"video/x-raw(ANY),width=[1,7680],height=[1,4320],pixel-aspect-ratio={{1/1,[1/2147483647,2147483647/1]}}\" ! \
         queue name=pictures max-size-buffers=1 max-size-bytes={MAX_SOURCE_BYTES} max-size-time=0 leaky=downstream ! \
         videoconvert ! video/x-raw,format=BGRx ! \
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
fn copy(sample: &gst::Sample, at: Instant) -> Option<Frame> {
    let info = video::VideoInfo::from_caps(sample.caps()?).ok()?;
    if info.format() != video::VideoFormat::Bgrx {
        return None;
    }
    let buffer = sample.buffer()?;
    let frame = video::VideoFrameRef::from_buffer_ref_readable(buffer, &info).ok()?;
    let (width, height) = (info.width(), info.height());
    let row = width as usize * 4;
    let stride = usize::try_from(frame.plane_stride()[0]).ok()?;
    let plane = frame.plane_data(0).ok()?;
    if width == 0 || height == 0 || stride < row || row * height as usize > MAX_SOURCE_BYTES {
        return None;
    }
    let mut data = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        data.extend_from_slice(plane.get(y * stride..y * stride + row)?);
    }
    Some(Frame {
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
            Some(Frame {
                width: 1,
                height: 1,
                data: vec![0, 1, 2, 0],
                hdr: false,
                at: Instant::now(),
            })
        };
        let mut clients = Readers::default();
        assert!(!clients.admit());
        clients.list.push(reader(1, true));
        assert!(clients.admit());
        clients.list.push(reader(2, true));
        clients.send(picture);
        assert_eq!(recv.try_recv().unwrap(), (1, "frame"));
        assert!(recv.try_recv().is_err());
        clients.list.push(reader(3, false));
        assert!(clients.admit());
        clients.send(picture);
        assert_eq!(
            recv.try_iter().collect::<Vec<_>>(),
            [(1, "frame"), (2, "frame")]
        );
        assert!(clients.admit());
        clients.remove(1);
        clients.send(picture);
        clients.send(picture);
        assert_eq!(recv.try_iter().collect::<Vec<_>>(), [(2, "frame")]);
        clients.remove(2);
        assert!(!clients.admit());
        clients.close();
        clients.close();
        assert!(clients.closed);
        assert_eq!(recv.try_iter().collect::<Vec<_>>(), [(3, "closed")]);
    }

    #[test]
    fn variable_rate_portal_frames_without_duration_obey_the_worker_gate() {
        gst::init().unwrap();
        let (sent, arrived) = std::sync::mpsc::channel();
        let paused = AtomicBool::new(true);
        let (bin, sink) = frame_bin(move || {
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
    fn a_still_source_is_stale_only_well_after_its_keepalive() {
        assert_eq!(stale_step(Duration::from_secs(2), 0), None);
        assert_eq!(stale_step(STALE, 0), Some(Stale::Repaint));
        assert_eq!(stale_step(STALE, 1), None);
        assert_eq!(stale_step(STALE * 2, 1), Some(Stale::Reset));
    }
}
