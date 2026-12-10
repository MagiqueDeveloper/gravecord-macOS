//! VideoToolbox hardware H.264. The native callback normalizes access units to Annex B.
#![allow(unsafe_code)]

use super::{Config, Output, Profile};
use crate::{Error, Result};
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::Duration;

type Compressed = extern "C" fn(*mut c_void, i32, *const u8, usize, bool, i64);

unsafe extern "C" {
    fn gc_vt_start(
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        gop: u32,
        baseline: bool,
        callback: Compressed,
        context: *mut c_void,
        error: *mut i32,
    ) -> *mut c_void;
    fn gc_vt_bitrate(encoder: *mut c_void, bitrate: u32) -> i32;
    fn gc_vt_encode(encoder: *mut c_void, bytes: *const u8, keyframe: bool, timestamp: i64) -> i32;
    fn gc_vt_destroy(encoder: *mut c_void);
}

extern "C" fn output(
    context: *mut c_void,
    status: i32,
    data: *const u8,
    length: usize,
    keyframe: bool,
    micros: i64,
) {
    // SAFETY: The queue outlives the VideoToolbox session and accepts callbacks from any thread.
    let queue = unsafe { &*context.cast::<OutputQueue>() };
    let result = if status != 0 {
        Err(Error::failed(format!(
            "VideoToolbox output failed ({status})"
        )))
    } else if data.is_null() || length == 0 || length > isize::MAX as usize || micros < 0 {
        Err(Error::failed("VideoToolbox returned invalid H.264 output"))
    } else {
        // SAFETY: The native bridge retains the contiguous Annex B access unit during this callback.
        let data = unsafe { std::slice::from_raw_parts(data, length) }.to_vec();
        Ok(Output {
            data,
            keyframe,
            at: Duration::from_micros(micros as u64),
        })
    };
    if queue.sender.try_send(result).is_err() {
        // A dropped access unit invalidates the reference chain. Report a backend failure.
        queue.overflow.store(true, Ordering::Release);
    }
}

struct OutputQueue {
    sender: SyncSender<Result<Output>>,
    overflow: AtomicBool,
}

pub(super) struct Encoder {
    native: NonNull<c_void>,
    input_len: usize,
    queue: Box<OutputQueue>,
    outputs: Receiver<Result<Output>>,
}

impl Encoder {
    pub(super) fn new_with_gop(config: Config, gop: Option<u32>) -> Result<Self> {
        if config.codec != crate::VideoCodec::H264 {
            return Err(Error::unavailable(format!(
                "VideoToolbox {} encoding is not implemented",
                config.codec.label()
            )));
        }
        let (sender, outputs) = mpsc::sync_channel(8);
        let queue = Box::new(OutputQueue {
            sender,
            overflow: AtomicBool::new(false),
        });
        let mut status = 0;
        // SAFETY: The sender is boxed for the session lifetime. The status pointer is used synchronously.
        let native = unsafe {
            gc_vt_start(
                config.width,
                config.height,
                config.fps,
                config.bitrate,
                gop.unwrap_or_else(|| config.gop()),
                matches!(config.profile, Profile::Baseline),
                output,
                std::ptr::from_ref(&*queue).cast_mut().cast(),
                &mut status,
            )
        };
        let native = NonNull::new(native).ok_or_else(|| {
            Error::unavailable(format!("VideoToolbox could not start ({status})"))
        })?;
        Ok(Self {
            native,
            input_len: config.width as usize * config.height as usize * 3 / 2,
            queue,
            outputs,
        })
    }

    pub(super) fn set_bitrate(&mut self, bitrate: u32) -> Result<()> {
        // SAFETY: The VideoToolbox handle is associated with this live encoder.
        let status = unsafe { gc_vt_bitrate(self.native.as_ptr(), bitrate) };
        if status != 0 {
            return Err(Error::failed(format!(
                "VideoToolbox refused the bitrate ({status})"
            )));
        }
        Ok(())
    }

    pub(super) fn encode(
        &mut self,
        nv12: &[u8],
        keyframe: bool,
        at: Duration,
    ) -> Result<Option<Output>> {
        if nv12.len() != self.input_len {
            return Err(Error::invalid(
                "VideoToolbox input does not match the configured size",
            ));
        }
        let timestamp = i64::try_from(at.as_micros())
            .map_err(|_| Error::invalid("VideoToolbox timestamp overflows"))?;
        // SAFETY: The native bridge copies the validated slice before returning and owns its pixel buffer.
        let status =
            unsafe { gc_vt_encode(self.native.as_ptr(), nv12.as_ptr(), keyframe, timestamp) };
        if status != 0 {
            return Err(Error::failed(format!(
                "VideoToolbox encode failed ({status})"
            )));
        }
        self.take_pending_output()
    }

    pub(super) fn take_pending_output(&mut self) -> Result<Option<Output>> {
        if self.queue.overflow.load(Ordering::Acquire) {
            return Err(Error::failed("VideoToolbox output queue overflowed"));
        }
        self.outputs.try_recv().ok().transpose()
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: The handle is uniquely owned. The bridge flushes and invalidates before this drops the sender.
        unsafe { gc_vt_destroy(self.native.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::Decoder;
    use crate::h264;
    use std::time::Instant;

    #[test]
    #[ignore = "requires an Apple silicon hardware encoder"]
    fn hardware_h264_smoke() {
        let config = super::super::tests::config(640, 360);
        let mut encoder = Encoder::new_with_gop(config, None).expect("VideoToolbox session");
        encoder
            .set_bitrate(750_000)
            .expect("hardware bitrate change");
        let picture = vec![128; (config.width * config.height * 3 / 2) as usize];
        let expected = Duration::from_millis(42);
        let mut result = encoder.encode(&picture, true, expected).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while result.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
            result = encoder.take_pending_output().unwrap();
        }
        let picture = result.expect("hardware encoded the synthetic picture");
        assert!(picture.keyframe && h264::has_parameter_sets(&picture.data));
        assert_eq!(picture.at, expected);
        let mut decoder = Decoder::software().unwrap();
        let decoded = decoder
            .decode(&picture.data)
            .unwrap()
            .expect("software decoded the hardware-encoded keyframe");
        assert_eq!(
            (decoded.width, decoded.height),
            (config.width, config.height)
        );
    }
}
