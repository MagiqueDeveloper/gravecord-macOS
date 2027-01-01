//! Screen sharing from the machine's side: which displays and windows can be shared, a picture of each for the picker,
//! and a worker that captures one and produces H.264 plus optional system audio. No network, no Discord.
//!
//! Capture is Windows Graphics Capture over the `windows` crate, the encoder is Media Foundation hardware H.264 with
//! openh264 as the fallback, and the audio is WASAPI process loopback: the shared window's process tree only, or for a
//! display everything but this process tree. macOS captures video and system audio with ScreenCaptureKit. On Linux
//! the ScreenCast portal picks the source and GStreamer reads its PipeWire stream, encoded with openh264. On X11
//! without that portal the X server is read directly. Other platforms return [`crate::Error::Unsupported`].

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
mod app_audio;
pub mod audio;
#[cfg(target_os = "linux")]
mod audio_linux;
mod heard;
mod settings;
#[cfg(windows)]
mod soundshare;
mod sources;

mod eyedropper;

#[cfg(windows)]
mod black_frame;
#[cfg(windows)]
mod capture;
#[cfg(target_os = "macos")]
#[path = "capture_mac.rs"]
mod capture;
#[cfg(target_os = "linux")]
#[path = "capture_linux.rs"]
mod capture;
#[cfg(target_os = "linux")]
pub use capture::{StreamPick, claim_pick};
#[cfg(any(target_os = "linux", test))]
mod gst_diag;
#[cfg(windows)]
mod duplication;
#[cfg(windows)]
mod enumerate;
#[cfg(windows)]
mod exclusive;
#[cfg(windows)]
mod gdi;
#[cfg(windows)]
mod keep_shown;
#[cfg(windows)]
mod last_look;
#[cfg(target_os = "linux")]
#[path = "enumerate_linux.rs"]
mod enumerate;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod worker;
#[cfg(any(target_os = "linux", test))]
mod x11;

use crate::convert::{PixelOrder, Raw, downscale_rgba};
use crate::{Error, Picture, Result};

pub use app_audio::{EmbeddedProcess, Lane as AppAudio};
pub use audio::{
    AudioApplication, AudioCapture, AudioChunk, AudioMode, AudioSelection, CHOOSES_APPLICATIONS,
    audio_applications, describe_application, set_audio_selection,
};
pub use eyedropper::pick_colour;
pub use settings::{
    BITRATE_HIGH, BITRATE_MIN, BITRATE_OVERRIDE_MAX, BITRATE_OVERRIDE_MIN, BITRATE_STANDARD,
    FRAME_RATES, MAX_FPS, MAX_HEIGHT, MAX_WIDTH, Overrides, Resolution, Settings, SourceId,
    StreamQuality, max_bitrate, offered_frame_rates, offered_resolutions, output_size, preset_box,
    required_quality, software_rate_change,
};
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub use worker::{PREVIEW_WIDTH, Worker};

/// Receives every picture the share's encoder takes, as the encoder takes it (NV12 or I420 at the share's size), for
/// the owner's own tile. It runs on a helper thread beside the encoder and must return quickly.
pub type LocalSink = std::sync::Arc<dyn Fn(Picture) + Send + Sync>;

/// A display or window that can be shared.
#[derive(Clone, Debug)]
pub struct Source {
    pub id: SourceId,
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// 0 when the system does not say.
    pub refresh_hz: u32,
    /// A window's icon (RGBA, at most 64x64); displays have none.
    pub icon: Option<Picture>,
}

/// The displays and then the titled windows that can be shared, this process's own after the others.
#[cfg(windows)]
pub fn sources() -> Result<Vec<Source>> {
    enumerate::sources()
}

#[cfg(target_os = "macos")]
pub fn sources() -> Result<Vec<Source>> {
    capture::sources()
}

/// Linux offers a window and a screen card for the desktop picker. On X11 without a portal it lists monitors
/// and windows directly. The first call queries the desktop and must run off the UI thread.
#[cfg(target_os = "linux")]
pub fn sources() -> Result<Vec<Source>> {
    if x11::in_use() {
        return x11::sources();
    }
    Ok(enumerate::sources())
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn sources() -> Result<Vec<Source>> {
    Err(Error::Unsupported("screen sources"))
}

/// Current dimensions of a capturable window handle without re-enumerating all sources.
#[cfg(windows)]
pub fn window_dimensions(hwnd: u64) -> Option<(u32, u32)> {
    enumerate::window_dimensions(hwnd)
}

#[cfg(target_os = "macos")]
pub fn window_dimensions(id: u64) -> Option<(u32, u32)> {
    capture::window_dimensions(id)
}

/// Whether `id` is currently visible on the active Space (not minimized, hidden, or on another Space).
#[cfg(target_os = "macos")]
pub fn window_is_onscreen(id: u64) -> bool {
    capture::window_is_onscreen(id)
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn window_dimensions(_hwnd: u64) -> Option<(u32, u32)> {
    None
}

/// Builds a [`Source`] for a live window handle even when minimized, cloaked, or hidden during Alt-Tab.
#[cfg(windows)]
pub fn window_source_fallback(hwnd: u64, fallback_name: &str) -> Option<Source> {
    enumerate::window_source_fallback(hwnd, fallback_name)
}

#[cfg(not(windows))]
pub fn window_source_fallback(_hwnd: u64, _fallback_name: &str) -> Option<Source> {
    None
}

/// Keeps a small picture of the game that fills the screen in front, for [`thumbnail`] once its window is minimized.
/// Called every few seconds with the processes of the running games, and the one in front if it fills the screen.
#[cfg(windows)]
pub fn watch_fullscreen_game(running: &[u32], in_front: Option<u32>) {
    last_look::watch(running, in_front);
}

#[cfg(not(windows))]
pub fn watch_fullscreen_game(_running: &[u32], _in_front: Option<u32>) {}

/// One picture of `source`, scaled down (never up) to fit `max_width` x `max_height`, RGBA.
#[cfg(any(windows, target_os = "macos"))]
pub fn thumbnail(source: &SourceId, max_width: u32, max_height: u32) -> Result<Picture> {
    if max_width == 0 || max_height == 0 {
        return Err(Error::invalid("thumbnail size must be nonzero"));
    }
    #[cfg(windows)]
    return worker::thumbnail(*source, max_width, max_height);
    #[cfg(target_os = "macos")]
    capture::thumbnail(*source, max_width, max_height)
}

/// A source the desktop's picker already chose ([`pick`]) has a picture, and so has a monitor or window of the X
/// server; the desktop picker's cards have none.
#[cfg(target_os = "linux")]
pub fn thumbnail(source: &SourceId, max_width: u32, max_height: u32) -> Result<Picture> {
    if max_width == 0 || max_height == 0 {
        return Err(Error::invalid("thumbnail size must be nonzero"));
    }
    if capture::read_directly(*source) {
        return x11::thumbnail(*source, max_width, max_height);
    }
    if !capture::is_picked(*source) {
        return Err(Error::Unsupported("screen thumbnails before a pick"));
    }
    worker::thumbnail(*source, max_width, max_height)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub fn thumbnail(_source: &SourceId, _max_width: u32, _max_height: u32) -> Result<Picture> {
    Err(Error::Unsupported("screen thumbnails"))
}

/// Whether the desktop's own picker chooses what is shared ([`pick`]), rather than a list this app makes. On Linux it
/// does until the first [`sources`] has found that it cannot. Never waits.
pub fn desktop_picks() -> bool {
    #[cfg(target_os = "linux")]
    return !x11::known_in_use();
    #[cfg(not(target_os = "linux"))]
    false
}

/// Whether a running share of `source` sends only the sound of the window it shows, so the choice of applications
/// ([`set_audio_selection`]) has no part in it.
pub fn hears_own_window(source: SourceId) -> bool {
    #[cfg(target_os = "linux")]
    return x11::hears_window(source);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = source;
        false
    }
}

/// Opens the desktop's picker for a window (or a screen) and keeps what the user chose, for [`thumbnail`] and a
/// share's [`Settings`]; returns the source that names it. Blocks until the user answers; `cancel` closes it.
#[cfg(target_os = "linux")]
pub fn pick(window: bool, cancel: &std::sync::atomic::AtomicBool) -> Result<SourceId> {
    capture::pick(window, cancel)
}

#[cfg(not(target_os = "linux"))]
pub fn pick(_window: bool, _cancel: &std::sync::atomic::AtomicBool) -> Result<SourceId> {
    Err(Error::Unsupported("the desktop's screen picker"))
}

/// Drops a cancelled preview only if it still belongs to this picker.
pub fn discard_pick(source: SourceId) {
    #[cfg(target_os = "linux")]
    capture::discard_pick(source);
    #[cfg(not(target_os = "linux"))]
    let _ = source;
}

/// Lets go of the last unclaimed [`pick`]. Running streams release their own selection.
pub fn forget_pick() {
    #[cfg(target_os = "linux")]
    capture::forget_pick();
}

/// Cuts a tight BGRA capture down to a thumbnail.
pub(crate) fn thumbnail_from(
    bgra: &[u8],
    width: u32,
    height: u32,
    max_width: u32,
    max_height: u32,
) -> Result<Picture> {
    downscale_rgba(
        Raw {
            width: width as usize,
            height: height as usize,
            stride: width as usize * 4,
            order: PixelOrder::Bgra,
            data: bgra,
        },
        max_width,
        max_height,
    )
}

/// Stub used on platforms without a screen capture backend.
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub struct Worker(());

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
impl Worker {
    pub fn start(
        _settings: Settings,
        _video: impl FnMut(crate::EncodedFrame) + Send + 'static,
        _audio: impl FnMut(AudioChunk) + Send + 'static,
    ) -> Result<Self> {
        Err(Error::Unsupported("screen sharing"))
    }

    pub fn set_bitrate(&self, _bitrate: u32) {}
    pub fn hold(&self, _held: bool) {}
    pub fn drop_every(&self, _interval: Option<u32>) {}
    pub fn force_keyframe(&self) {}
    pub fn set_local_sink(&self, _sink: Option<LocalSink>) {}
    pub fn set_local_preview_enabled(&self, _enabled: bool) {}
    pub fn local_bt709_flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))
    }
    pub fn take_preview(&self) -> Option<Picture> {
        None
    }
    pub fn backend(&self) -> Option<crate::Backend> {
        None
    }
    pub fn fell_back(&self) -> bool {
        false
    }
    pub fn soundshare_failed(&self) -> bool {
        false
    }
    pub fn captured(&self) -> u64 {
        0
    }
    pub fn hdr_frames(&self) -> u64 {
        0
    }
    pub fn hdr_capable(&self) -> bool {
        false
    }
    pub fn encoded(&self) -> u64 {
        0
    }
    pub fn finished(&self) -> bool {
        true
    }
    pub fn source_closed(&self) -> bool {
        false
    }
    pub fn is_source_idle(&self) -> bool {
        false
    }
    pub fn error(&self) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_keep_the_aspect_ratio_and_never_grow() {
        // 4x2 BGRA: left half blue (B=255), right half red.
        let mut bgra = Vec::new();
        for _ in 0..2 {
            for x in 0..4 {
                bgra.extend_from_slice(if x < 2 {
                    &[255, 0, 0, 255]
                } else {
                    &[0, 0, 255, 255]
                });
            }
        }
        let small = thumbnail_from(&bgra, 4, 2, 2, 2).unwrap();
        assert_eq!((small.width, small.height), (2, 1));
        let small_bytes = small.cpu_bytes().unwrap();
        assert_eq!(&small_bytes[..4], &[0, 0, 255, 255]);
        assert_eq!(&small_bytes[4..8], &[255, 0, 0, 255]);
        let same = thumbnail_from(&bgra, 4, 2, 100, 100).unwrap();
        assert_eq!((same.width, same.height), (4, 2));
    }
}
