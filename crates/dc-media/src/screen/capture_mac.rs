//! ScreenCaptureKit supplies BGRA video and optional 48 kHz stereo system audio.
#![allow(unsafe_code)]

use super::audio::{AudioChunk, CHANNELS, MAX_AUDIO_SAMPLES, sanitize};
use super::sources::{DisplayInfo, WindowInfo, assemble};
use super::{Settings, Source, SourceId, thumbnail_from};
use crate::apple::{ErrorBuffer, VideoFrame, WantFrame, error_text, pack_bgra};
use crate::{Error, Picture, Result};
use std::ffi::{CStr, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::Mutex;
use std::time::Instant;

type SourceCallback = extern "C" fn(*mut c_void, u32, bool, *const c_char, u32, u32, u32, u32);
type AudioCallback = extern "C" fn(*mut c_void, *const f32, *const f32, usize);
type ConcealedCallback = extern "C" fn(*mut c_void);
type ClosedCallback = extern "C" fn(*mut c_void, *const c_char);

unsafe extern "C" {
    fn gc_screen_sources(
        emit: SourceCallback,
        context: *mut c_void,
        error: *mut c_char,
        error_len: usize,
        permission_denied: *mut bool,
    ) -> bool;
    fn gc_screen_window_dimensions(id: u32, width: *mut u32, height: *mut u32) -> bool;
    fn gc_screen_window_exists(id: u32) -> bool;
    fn gc_screen_thumbnail(
        id: u32,
        window: bool,
        width: u32,
        height: u32,
        video: VideoFrame,
        context: *mut c_void,
        error: *mut c_char,
        error_len: usize,
    ) -> bool;
    fn gc_screen_start(
        id: u32,
        window: bool,
        width: u32,
        height: u32,
        fps: u32,
        cursor: bool,
        want: WantFrame,
        video: VideoFrame,
        audio: Option<AudioCallback>,
        concealed: ConcealedCallback,
        closed: ClosedCallback,
        context: *mut c_void,
        audio_failed: *mut bool,
        error: *mut c_char,
        error_len: usize,
        permission_denied: *mut bool,
    ) -> *mut c_void;
    fn gc_screen_stop(handle: *mut c_void);
}

#[derive(Default)]
struct SourceList {
    displays: Vec<DisplayInfo>,
    windows: Vec<WindowInfo>,
}

extern "C" fn add_source(
    context: *mut c_void,
    id: u32,
    window: bool,
    name: *const c_char,
    width: u32,
    height: u32,
    refresh_hz: u32,
    pid: u32,
) {
    if name.is_null() {
        return;
    }
    // SAFETY: The bridge synchronously supplies a NUL-terminated name and exclusively borrows the vector.
    let (sources, name) = unsafe {
        (
            &mut *context.cast::<SourceList>(),
            CStr::from_ptr(name).to_string_lossy().into_owned(),
        )
    };
    if window {
        sources.windows.push(WindowInfo {
            hwnd: u64::from(id),
            title: name,
            pid,
            width,
            height,
            refresh_hz,
            visible: true,
            ..Default::default()
        });
    } else {
        sources.displays.push(DisplayInfo {
            handle: u64::from(id),
            name,
            width,
            height,
            refresh_hz,
        });
    }
}

pub(super) fn sources() -> Result<Vec<Source>> {
    let mut sources = SourceList::default();
    let mut error: ErrorBuffer = [0; 512];
    let mut permission_denied = false;
    // SAFETY: All outputs outlive the synchronous bridge call.
    let success = unsafe {
        gc_screen_sources(
            add_source,
            std::ptr::from_mut(&mut sources).cast(),
            error.as_mut_ptr(),
            error.len(),
            &mut permission_denied,
        )
    };
    if !success {
        return Err(screen_error(&error, permission_denied));
    }
    Ok(assemble(
        sources.displays,
        sources.windows,
        std::process::id(),
        |_| None,
    ))
}

fn screen_error(error: &ErrorBuffer, permission_denied: bool) -> Error {
    if permission_denied {
        Error::ScreenRecordingPermission
    } else {
        Error::unavailable(error_text(error))
    }
}

pub(super) fn window_dimensions(id: u64) -> Option<(u32, u32)> {
    let id = u32::try_from(id).ok()?;
    let (mut width, mut height) = (0, 0);
    // SAFETY: The bridge only writes the two valid pointers during this call.
    let found = unsafe { gc_screen_window_dimensions(id, &mut width, &mut height) };
    found.then_some((width, height))
}

fn native_id(id: SourceId) -> Result<(u32, bool)> {
    let (id, window) = match id {
        SourceId::Display(id) => (id, false),
        SourceId::Window(id) => (id, true),
    };
    let id = u32::try_from(id).map_err(|_| Error::invalid("invalid macOS screen source id"))?;
    Ok((id, window))
}

pub(super) struct Frame {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) data: Vec<u8>,
    pub(super) at: Instant,
    /// Whether this frame came from an HDR source and was tonemapped to SDR BGRA. ScreenCaptureKit here hands
    /// over SDR pixels, so it stays false.
    pub(super) hdr: bool,
}

unsafe fn read_video(
    data: *const u8,
    len: usize,
    width: usize,
    height: usize,
    stride: usize,
) -> Option<Frame> {
    let at = Instant::now();
    let (w, h) = (width.try_into().ok()?, height.try_into().ok()?);
    // SAFETY: The caller is a bridge callback owning the locked CoreVideo memory for this call.
    let data = unsafe { pack_bgra(data, len, width, height, stride) }?;
    Some(Frame {
        width: w,
        height: h,
        data,
        at,
        hdr: false,
    })
}

pub(super) fn thumbnail(id: SourceId, max_width: u32, max_height: u32) -> Result<Picture> {
    extern "C" fn receive(
        context: *mut c_void,
        data: *const u8,
        len: usize,
        width: usize,
        height: usize,
        stride: usize,
    ) {
        // SAFETY: The bridge calls once on the thumbnail caller's thread, with readable pixel data.
        unsafe {
            *context.cast::<Option<Frame>>() = read_video(data, len, width, height, stride);
        }
    }

    let (id, window) = native_id(id)?;
    let mut frame: Option<Frame> = None;
    let mut error: ErrorBuffer = [0; 512];
    // SAFETY: The bridge uses the provided buffers only during this call.
    let captured = unsafe {
        gc_screen_thumbnail(
            id,
            window,
            max_width,
            max_height,
            receive,
            std::ptr::from_mut(&mut frame).cast(),
            error.as_mut_ptr(),
            error.len(),
        )
    };
    if !captured {
        return Err(Error::unavailable(error_text(&error)));
    }
    let frame = frame.ok_or_else(|| Error::failed("The screenshot did not contain valid video"))?;
    thumbnail_from(
        &frame.data,
        frame.width,
        frame.height,
        max_width,
        max_height,
    )
}

type Sound = Box<dyn FnMut(AudioChunk) + Send>;

struct Callbacks {
    want: Box<dyn Fn() -> bool + Send + Sync>,
    video: Box<dyn Fn(Frame) + Send + Sync>,
    audio: Mutex<Sound>,
    concealed: Box<dyn Fn() + Send + Sync>,
    closed: Box<dyn Fn(String) + Send + Sync>,
}

fn callback<T>(context: *mut c_void, invoke: impl FnOnce(&Callbacks) -> T) -> Option<T> {
    // SAFETY: Native capture drains its dispatch queue and disables callbacks before dropping this box.
    let callbacks = unsafe { &*context.cast::<Callbacks>() };
    match catch_unwind(AssertUnwindSafe(|| invoke(callbacks))) {
        Ok(value) => Some(value),
        Err(_) => {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                (callbacks.closed)("The screen capture callback failed".into());
            }));
            None
        }
    }
}

extern "C" fn want_video(context: *mut c_void) -> bool {
    callback(context, |callbacks| (callbacks.want)()).unwrap_or(false)
}

extern "C" fn video(
    context: *mut c_void,
    data: *const u8,
    len: usize,
    width: usize,
    height: usize,
    stride: usize,
) {
    callback(context, |callbacks| {
        // SAFETY: The bridge owns and locks the live pixel buffer during this callback.
        if let Some(frame) = unsafe { read_video(data, len, width, height, stride) } {
            (callbacks.video)(frame);
        }
    });
}

extern "C" fn audio(context: *mut c_void, first: *const f32, second: *const f32, frames: usize) {
    if first.is_null()
        || frames == 0
        || frames > isize::MAX as usize / (CHANNELS * size_of::<f32>())
    {
        return;
    }
    callback(context, |callbacks| {
        let mut audio = callbacks
            .audio
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        // SAFETY: The bridge validates sample format and buffer sizes and retains the audio
        // block across this call. A null second pointer describes packed interleaved audio.
        let first = unsafe {
            std::slice::from_raw_parts(first, frames * if second.is_null() { CHANNELS } else { 1 })
        };
        if second.is_null() {
            for samples in first.chunks(MAX_AUDIO_SAMPLES) {
                let mut samples = samples.to_vec();
                sanitize(&mut samples);
                audio(AudioChunk { samples });
            }
        } else {
            // SAFETY: Both planar channel pointers each address `frames` contiguous floats.
            let second = unsafe { std::slice::from_raw_parts(second, frames) };
            let block = MAX_AUDIO_SAMPLES / CHANNELS;
            for (left, right) in first.chunks(block).zip(second.chunks(block)) {
                let mut samples = Vec::with_capacity(left.len() * CHANNELS);
                for (left, right) in left.iter().zip(right) {
                    samples.extend_from_slice(&[*left, *right]);
                }
                sanitize(&mut samples);
                audio(AudioChunk { samples });
            }
        }
    });
}

extern "C" fn closed(context: *mut c_void, reason: *const c_char) {
    if !reason.is_null() {
        callback(context, |callbacks| {
            // SAFETY: The bridge supplies a NUL-terminated message valid for the call.
            let reason = unsafe { CStr::from_ptr(reason) }
                .to_string_lossy()
                .into_owned();
            (callbacks.closed)(reason);
        });
    }
}

extern "C" fn concealed(context: *mut c_void) {
    callback(context, |callbacks| (callbacks.concealed)());
}

pub(super) struct Capture {
    native: NonNull<c_void>,
    window_id: Option<u32>,
    last_alive_check: Mutex<Instant>,
    _callbacks: Box<Callbacks>,
}

impl Capture {
    /// macOS delivers capture events on its own queue; there is no window message queue to pump.
    pub(super) fn pump_events(&self) {}

    /// Periodically verifies a shared window still exists in case ScreenCaptureKit does not fire `didStopWithError:`.
    pub(super) fn is_source_alive(&self) -> bool {
        let Some(window_id) = self.window_id else {
            return true;
        };
        let mut last = self
            .last_alive_check
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if last.elapsed() < std::time::Duration::from_millis(500) {
            return true;
        }
        *last = Instant::now();
        // SAFETY: Pure read-only CoreGraphics window list query.
        unsafe { gc_screen_window_exists(window_id) }
    }

    /// Maps window liveness to the worker's `SourceState` contract.
    pub(super) fn source_state(&self, stopping: bool) -> super::worker::SourceState {
        if stopping || !self.is_source_alive() {
            super::worker::SourceState::Closed
        } else {
            super::worker::SourceState::Alive
        }
    }

    pub(super) fn start(
        settings: Settings,
        want: impl Fn() -> bool + Send + Sync + 'static,
        frame: impl Fn(Frame) + Send + Sync + 'static,
        on_concealed: impl Fn() + Send + Sync + 'static,
        on_closed: impl Fn(String) + Send + Sync + 'static,
        on_audio: impl FnMut(AudioChunk) + Send + 'static,
    ) -> Result<(Self, bool)> {
        let (id, window) = native_id(settings.source)?;
        let callbacks = Box::new(Callbacks {
            want: Box::new(want),
            video: Box::new(frame),
            audio: Mutex::new(Box::new(on_audio)),
            concealed: Box::new(on_concealed),
            closed: Box::new(on_closed),
        });
        let mut audio_failed = false;
        let mut permission_denied = false;
        let mut error: ErrorBuffer = [0; 512];
        // SAFETY: The callback box stays live until native capture stops. The bridge only touches
        // the error, permission_denied and audio_failed buffers before returning.
        let native = unsafe {
            gc_screen_start(
                id,
                window,
                settings.width,
                settings.height,
                settings.fps,
                settings.cursor,
                want_video,
                video,
                settings.audio.then_some(audio),
                concealed,
                closed,
                std::ptr::from_ref(&*callbacks).cast_mut().cast(),
                &mut audio_failed,
                error.as_mut_ptr(),
                error.len(),
                &mut permission_denied,
            )
        };
        let native = NonNull::new(native).ok_or_else(|| screen_error(&error, permission_denied))?;
        if audio_failed {
            tracing::warn!(reason = %error_text(&error), "ScreenCaptureKit started without system audio");
        }
        Ok((
            Self {
                native,
                window_id: window.then_some(id),
                last_alive_check: Mutex::new(Instant::now()),
                _callbacks: callbacks,
            },
            audio_failed,
        ))
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // SAFETY: The retained handle is uniquely owned. After stop, no callbacks borrow the box.
        unsafe { gc_screen_stop(self.native.as_ptr()) };
    }
}
