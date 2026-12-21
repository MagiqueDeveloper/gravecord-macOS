//! AVFoundation supplies BGRA frames on its delegate queue. The Rust camera worker owns encoding.
#![allow(unsafe_code)]

use super::frame::{CaptureFormat, FrameSizing, convert_to_rgba_sized};
use super::{CameraDevice, DeviceRef, PixelFormat};
use crate::apple::{ErrorBuffer, VideoFrame, WantFrame, error_text, pack_bgra};
use crate::camera::Target;
use crate::{Error, Result};
use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::NonNull;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, RecvTimeoutError, SyncSender},
};
use std::time::{Duration, Instant};

type DeviceCallback = extern "C" fn(*mut c_void, *const c_char, *const c_char);

unsafe extern "C" {
    fn gc_list_cameras(callback: DeviceCallback, context: *mut c_void);
    fn gc_camera_start(
        uid: *const c_char,
        width: u32,
        height: u32,
        fps: u32,
        want: WantFrame,
        frame: VideoFrame,
        context: *mut c_void,
        error: *mut c_char,
        error_len: usize,
    ) -> *mut c_void;
    fn gc_camera_stop(handle: *mut c_void);
}

pub(super) fn devices() -> Result<Vec<CameraDevice>> {
    extern "C" fn add(context: *mut c_void, id: *const c_char, name: *const c_char) {
        if id.is_null() || name.is_null() {
            return;
        }
        // SAFETY: This synchronous callback exclusively borrows the caller's vector. The strings are
        // NUL-terminated AVFoundation strings valid during the call.
        let (devices, id, name) = unsafe {
            (
                &mut *context.cast::<Vec<CameraDevice>>(),
                CStr::from_ptr(id),
                CStr::from_ptr(name),
            )
        };
        if let Ok(id) = id.to_str()
            && !id.is_empty()
        {
            devices.push(CameraDevice {
                id: format!("avf:{id}"),
                name: name.to_string_lossy().into_owned(),
            });
        }
    }

    let mut devices: Vec<CameraDevice> = Vec::new();
    // SAFETY: The bridge finishes using the pointer before returning.
    unsafe { gc_list_cameras(add, (&mut devices as *mut Vec<CameraDevice>).cast()) };
    Ok(devices)
}

struct Frames {
    send: SyncSender<(u32, u32, Vec<u8>)>,
    pending: AtomicBool,
    target: Target,
    sizing: FrameSizing,
    // AVFoundation may choose a mode that cannot run at the requested rate. Keep the shared encoder
    // at its configured cadence even when the device delivers more frames.
    next: Cell<Instant>,
}

extern "C" fn want(context: *mut c_void) -> bool {
    // SAFETY: The delegate queue serializes calls to want and frame. Frames outlives that queue's callbacks.
    let frames = unsafe { &*context.cast::<Frames>() };
    let now = Instant::now();
    !frames.pending.load(Ordering::Acquire) && now >= frames.next.get()
}

extern "C" fn frame(
    context: *mut c_void,
    data: *const u8,
    len: usize,
    width: usize,
    height: usize,
    stride: usize,
) {
    if width > 4096 || height > 4096 {
        return;
    }
    // SAFETY: The delegate owns the live pixel buffer and invokes Rust only on its serial queue.
    let Some(bgra) = (unsafe { pack_bgra(data, len, width, height, stride) }) else {
        return;
    };
    // SAFETY: As in want(), only this serialized callback accesses these fields.
    let frames = unsafe { &*context.cast::<Frames>() };
    let format = CaptureFormat {
        pixel: PixelFormat::Rgb32,
        width,
        height,
        stride: 0,
    };
    let Ok((out_w, out_h, rgba)) = convert_to_rgba_sized(
        &bgra,
        0,
        format,
        frames.target.width,
        frames.target.height,
        frames.sizing,
    ) else {
        return;
    };
    let (Ok(out_w), Ok(out_h)) = (u32::try_from(out_w), u32::try_from(out_h)) else {
        return;
    };
    let period = Duration::from_micros(1_000_000 / u64::from(frames.target.fps.max(1)));
    let now = Instant::now();
    // Stay on the same clock grid so jitter around an exact 15 fps device rate does not halve it.
    let next = frames.next.get();
    let late = now.saturating_duration_since(next);
    frames
        .next
        .set(next + period * (late.as_micros() / period.as_micros() + 1) as u32);
    frames.pending.store(true, Ordering::Release);
    if frames.send.try_send((out_w, out_h, rgba)).is_err() {
        frames.pending.store(false, Ordering::Release);
    }
}

struct NativeCamera(NonNull<c_void>);

impl Drop for NativeCamera {
    fn drop(&mut self) {
        // SAFETY: The retained handle is uniquely owned here. The bridge waits for callbacks to finish.
        unsafe { gc_camera_stop(self.0.as_ptr()) };
    }
}

pub(super) fn run(
    stop: &AtomicBool,
    device: Option<DeviceRef<'_>>,
    target: Target,
    sizing: FrameSizing,
    opened: &mut dyn FnMut(u32, u32),
    emit: &mut dyn FnMut(u32, u32, Vec<u8>) -> Result<()>,
) -> Result<()> {
    let uid = match device {
        Some(DeviceRef::AvFoundation(uid)) => {
            Some(CString::new(uid).map_err(|_| Error::invalid("camera device id contains a NUL"))?)
        }
        None => None,
        _ => {
            return Err(Error::invalid(
                "camera device id is not an AVFoundation device",
            ));
        }
    };
    let (send, receive) = mpsc::sync_channel(1);
    // This box remains on the camera worker until after the native capture is stopped.
    let frames = Box::new(Frames {
        send,
        pending: AtomicBool::new(false),
        target,
        sizing,
        next: Cell::new(Instant::now()),
    });
    let context = std::ptr::from_ref(&*frames).cast_mut().cast();
    let mut error: ErrorBuffer = [0; 512];
    // SAFETY: uid and the error buffer live for the call. Callback state lives until NativeCamera drops.
    let native = unsafe {
        gc_camera_start(
            uid.as_ref().map_or(std::ptr::null(), |uid| uid.as_ptr()),
            target.width as u32,
            target.height as u32,
            target.fps,
            want,
            frame,
            context,
            error.as_mut_ptr(),
            error.len(),
        )
    };
    let _camera =
        NativeCamera(NonNull::new(native).ok_or_else(|| Error::unavailable(error_text(&error)))?);
    let mut first_picture = true;
    let mut last = Instant::now();
    while !stop.load(Ordering::Acquire) {
        match receive.recv_timeout(Duration::from_millis(100)) {
            Ok((width, height, picture)) => {
                // Only this atomic field is accessed outside the delegate queue.
                frames.pending.store(false, Ordering::Release);
                last = Instant::now();
                if std::mem::take(&mut first_picture) {
                    opened(width, height);
                }
                if !stop.load(Ordering::Acquire) {
                    emit(width, height, picture)?;
                }
            }
            Err(RecvTimeoutError::Timeout) if last.elapsed() < Duration::from_secs(5) => {}
            Err(_) => return Err(Error::unavailable("The camera stopped delivering pictures")),
        }
    }
    Ok(())
}
