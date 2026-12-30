//! A share or a preview of an X11 monitor or window: a thread that looks at it at the share's frame rate.

use super::view::{Look, Shot, View};
use crate::screen::capture::Frame;
use crate::screen::{SourceId, thumbnail_from};
use crate::{Error, Picture, Result};
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often the last picture is handed over while nothing changes, so the share does not take the source for stale.
const REPEAT: Duration = Duration::from_secs(1);
/// How long a preview waits for a window that is just changing its size.
const PREVIEW_TIMEOUT: Duration = Duration::from_millis(500);

/// What the capture's thread shares with its owner.
struct Live {
    source: SourceId,
    /// The picture's width above its height; 0 before the first.
    size: AtomicU64,
    stop: AtomicBool,
    ended: AtomicBool,
}

impl Live {
    fn resized(&self, (width, height): (u32, u32)) {
        self.size.store(
            u64::from(width) << 32 | u64::from(height),
            Ordering::Release,
        );
    }
}

static LIVE: Mutex<Vec<Weak<Live>>> = Mutex::new(Vec::new());

/// The size of a source that is being shared, which may have changed since it was listed. Never waits.
pub(in crate::screen) fn dimensions(source: SourceId) -> Option<(u32, u32)> {
    let live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    let size = live
        .iter()
        .rev()
        .filter_map(Weak::upgrade)
        .find(|live| live.source == source && !live.ended.load(Ordering::Acquire))?
        .size
        .load(Ordering::Acquire);
    (size != 0).then_some(((size >> 32) as u32, size as u32))
}

pub(in crate::screen) struct Capture {
    live: Arc<Live>,
    thread: Option<JoinHandle<()>>,
    end_logged: bool,
}

impl Drop for Capture {
    fn drop(&mut self) {
        // The callbacks are gone before another capture starts.
        self.live.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

impl Capture {
    /// Starts reading `source` `fps` times a second. `want` is asked once each time, before anything is copied;
    /// `deliver` gets each picture that differs from the last, and the last one again every second.
    pub(in crate::screen) fn start(
        source: SourceId,
        cursor: bool,
        fps: u32,
        want: impl Fn() -> bool + Send + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        Self::start_with(source, cursor, fps, true, want, deliver, on_closed)
    }

    pub(super) fn start_with(
        source: SourceId,
        cursor: bool,
        fps: u32,
        shared: bool,
        want: impl Fn() -> bool + Send + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + 'static,
    ) -> Result<Self> {
        let view = View::open(source, cursor, shared)?;
        let live = Arc::new(Live {
            source,
            size: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            ended: AtomicBool::new(false),
        });
        if let Some(size) = view.size() {
            live.resized(size);
        }
        {
            let mut all = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|live| live.strong_count() > 0);
            all.push(Arc::downgrade(&live));
        }
        let shared = live.clone();
        let interval = Duration::from_secs(1) / fps.max(1);
        let thread = std::thread::Builder::new()
            .name("dc-media-x11-capture".into())
            .spawn(move || {
                run(view, &shared, interval, want, deliver);
                shared.ended.store(true, Ordering::Release);
                if !shared.stop.load(Ordering::Acquire) {
                    on_closed();
                }
            })
            .map_err(|_| Error::unavailable("the screen capture thread could not start"))?;
        Ok(Self {
            live,
            thread: Some(thread),
            end_logged: false,
        })
    }

    pub(in crate::screen) fn is_source_alive(&self) -> bool {
        !self.live.ended.load(Ordering::Acquire)
    }

    /// Whether the source ended by itself, written to the log once.
    pub(in crate::screen) fn ended(&mut self, stop_requested: bool) -> bool {
        let ended = !self.is_source_alive();
        if ended && !stop_requested && !self.end_logged {
            self.end_logged = true;
            tracing::warn!("x11 screen capture ended by itself");
        }
        ended
    }
}

/// Looks at the source until it is gone or the capture stops.
fn run(
    mut view: View,
    live: &Live,
    interval: Duration,
    want: impl Fn() -> bool,
    mut deliver: impl FnMut(Frame),
) {
    let mut due = Instant::now();
    let mut delivered: Option<Instant> = None;
    while !live.stop.load(Ordering::Acquire) {
        let shot = if want() {
            match view.look() {
                Ok(Look::New(shot)) => Some(shot),
                Ok(Look::Same | Look::Hidden) => {
                    if delivered.is_some_and(|at| at.elapsed() >= REPEAT) {
                        view.again()
                    } else {
                        None
                    }
                }
                Ok(Look::Gone) => return,
                Err(error) => {
                    tracing::warn!(%error, "the connection to the X server ended");
                    return;
                }
            }
        } else {
            match view.follow() {
                Ok(true) => None,
                Ok(false) => return,
                Err(error) => {
                    tracing::warn!(%error, "the connection to the X server ended");
                    return;
                }
            }
        };
        if let Some(size) = view.size() {
            live.resized(size);
        }
        if let Some(Shot {
            width,
            height,
            data,
        }) = shot
        {
            let at = Instant::now();
            delivered = Some(at);
            deliver(Frame {
                width,
                height,
                data,
                at,
                hdr: false,
            });
        }
        due += interval;
        let now = Instant::now();
        if due <= now {
            // Behind: the rate starts over from here rather than catching up in a burst.
            due = now;
        }
        while !live.stop.load(Ordering::Acquire) {
            let left = due.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            std::thread::park_timeout(left);
        }
    }
}

/// One picture of `source` for the picker, without the pointer.
pub(in crate::screen) fn thumbnail(
    source: SourceId,
    max_width: u32,
    max_height: u32,
) -> Result<Picture> {
    let mut view = View::open(source, false, true)?;
    let deadline = Instant::now() + PREVIEW_TIMEOUT;
    loop {
        if let Ok(Look::New(shot)) = view.look() {
            return thumbnail_from(&shot.data, shot.width, shot.height, max_width, max_height);
        }
        if Instant::now() >= deadline {
            return Err(Error::unavailable("the source produced no picture"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
