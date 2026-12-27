//! Win32 GDI capture (`BitBlt` and `PrintWindow` on a dedicated timeout worker) and Z-order occlusion checks for
//! screen-share fallbacks and picker thumbnails.
#![allow(unsafe_code)]

use super::capture::client_crop;
use super::duplication::{CapturedCursor, current_cursor, pointer_origin};
use super::enumerate::{Geometry, client_geometry};
use crate::{Error, Result};
use std::collections::HashSet;
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, RecvTimeoutError},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, HWND, LPARAM, RECT},
        Graphics::{
            Dwm::{DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Gdi::{
                BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
                CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
                HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject,
            },
        },
        Storage::Xps::{PW_CLIENTONLY, PrintWindow},
        System::{
            StationsAndDesktops::{CloseDesktop, GetThreadDesktop, HDESK, SetThreadDesktop},
            Threading::{GetCurrentProcess, GetCurrentThreadId},
        },
        UI::WindowsAndMessaging::{
            DI_NORMAL, DrawIconEx, EnumChildWindows, EnumWindows, GWL_EXSTYLE, GetClassNameW,
            GetIconInfo, GetWindowDisplayAffinity, GetWindowLongW, GetWindowRect,
            GetWindowThreadProcessId, ICONINFO, IsIconic, IsWindow, IsWindowVisible,
            PW_RENDERFULLCONTENT, WDA_NONE, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
            WS_EX_TRANSPARENT,
        },
    },
    core::BOOL,
};

/// Timeout for a live share `PrintWindow` call before abandoning the stuck call.
pub(crate) const PRINT_WINDOW_LIVE_TIMEOUT: Duration = Duration::from_secs(5);
/// Timeout for a picker thumbnail `PrintWindow` call.
pub(crate) const PRINT_WINDOW_THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(1);

/// Window handles that currently have an in-flight `PrintWindow` call. Kept process-wide so a hung window never
/// piles up extra stuck threads across repeated thumbnail or live-capture attempts.
fn in_flight_print_windows() -> &'static Mutex<HashSet<u64>> {
    static IN_FLIGHT: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();
    IN_FLIGHT.get_or_init(|| Mutex::new(HashSet::new()))
}

struct InFlightGuard(u64);

impl InFlightGuard {
    fn try_acquire(hwnd: HWND) -> Option<Self> {
        let key = hwnd.0 as usize as u64;
        if key == 0 {
            return None;
        }
        let mut set = in_flight_print_windows()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if set.insert(key) {
            Some(Self(key))
        } else {
            None
        }
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        let mut set = in_flight_print_windows()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        set.remove(&self.0);
    }
}

/// A screen-coordinate rectangle in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub(crate) fn from_rect(rect: RECT) -> Self {
        Self {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }

    pub(crate) fn width(self) -> u32 {
        (self.right - self.left).max(0) as u32
    }

    pub(crate) fn height(self) -> u32 {
        (self.bottom - self.top).max(0) as u32
    }

    pub(crate) fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    pub(crate) fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.left < other.right
            && self.right > other.left
            && self.top < other.bottom
            && self.bottom > other.top
    }

    pub(crate) fn contains_point(self, x: i32, y: i32) -> bool {
        !self.is_empty() && x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// Snapshot of a window's frame and capture rectangle, compared before and after a copy so a window that moved or
/// resized mid-copy is dropped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CapturedWindowGeometry {
    pub frame: ScreenRect,
    pub capture: ScreenRect,
    pub client_only: bool,
}

/// Attributes of a window above the target in Z-order, used by the pure occlusion check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AboveWindow {
    pub visible: bool,
    pub iconic: bool,
    pub cloaked: bool,
    pub click_through_overlay: bool,
    pub is_live_preview: bool,
    pub is_tab_proxy: bool,
    pub rect: Option<ScreenRect>,
}

/// Returns `true` when `target` (or `point` inside `target`) is not covered by any window in `above`.
///
/// Fails closed: if `target` is empty, if `point` is outside `target`, or if a visible non-ignored above window has
/// no readable rectangle, returns `false`.
pub(crate) fn check_occlusion(
    target: ScreenRect,
    point: Option<(i32, i32)>,
    above: &[AboveWindow],
) -> bool {
    if target.is_empty() {
        return false;
    }
    if let Some((px, py)) = point
        && !target.contains_point(px, py)
    {
        return false;
    }
    for window in above {
        if window.is_live_preview {
            return false;
        }
        if !window.visible
            || window.iconic
            || window.cloaked
            || window.click_through_overlay
            || window.is_tab_proxy
        {
            continue;
        }
        let Some(rect) = window.rect else {
            return false;
        };
        if rect.is_empty() {
            continue;
        }
        let covers = match point {
            Some((px, py)) => rect.contains_point(px, py),
            None => rect.intersects(target),
        };
        if covers {
            return false;
        }
    }
    true
}

/// Returns `true` when every pixel in tightly packed BGRA has `B == 0 && G == 0 && R == 0` (regardless of alpha).
/// Used to detect hardware-accelerated windows whose `PrintWindow` result is solid black.
pub(crate) fn is_all_black_bgra(bgra: &[u8], width: u32, height: u32) -> bool {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 {
        return false;
    }
    let Some(expected) = w.checked_mul(h).and_then(|pixels| pixels.checked_mul(4)) else {
        return false;
    };
    if bgra.len() != expected {
        return false;
    }
    const GRID: usize = 16;
    let cols = w.min(GRID);
    let rows = h.min(GRID);
    for gy in 0..rows {
        let y = if rows == 1 {
            0
        } else {
            gy * (h - 1) / (rows - 1)
        };
        let row_off = y * w * 4;
        for gx in 0..cols {
            let x = if cols == 1 {
                0
            } else {
                gx * (w - 1) / (cols - 1)
            };
            let off = row_off + x * 4;
            if (bgra[off] | bgra[off + 1] | bgra[off + 2]) != 0 {
                return false;
            }
        }
    }
    bgra.chunks_exact(4)
        .all(|px| (px[0] | px[1] | px[2]) == 0)
}

pub(crate) fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: read-only DWM attribute query into an initialized local.
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

/// Returns `true` only when a `GetWindowDisplayAffinity` query succeeded and reported `WDA_NONE`.
/// Fails closed on any non-zero affinity or query error.
pub(crate) fn display_affinity_is_allowed(query: std::result::Result<u32, ()>) -> bool {
    matches!(query, Ok(affinity) if affinity == WDA_NONE.0)
}

#[cfg(test)]
fn test_excluded_affinity_hwnds() -> &'static Mutex<HashSet<u64>> {
    static EXCLUDED: OnceLock<Mutex<HashSet<u64>>> = OnceLock::new();
    EXCLUDED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Whether the window is left out of every capture, a duplicated monitor included (`WDA_EXCLUDEFROMCAPTURE`).
pub(crate) fn window_excluded_from_capture(hwnd: HWND) -> bool {
    let mut affinity = 0u32;
    // SAFETY: read-only Win32 query into an initialized local `u32`.
    unsafe { GetWindowDisplayAffinity(hwnd, &raw mut affinity) }.is_ok()
        && affinity == windows::Win32::UI::WindowsAndMessaging::WDA_EXCLUDEFROMCAPTURE.0
}

/// Returns `true` only when `GetWindowDisplayAffinity` succeeds and reports `WDA_NONE`.
/// Fails closed if the query fails or any display affinity is set.
pub(crate) fn window_display_affinity_allowed(hwnd: HWND) -> bool {
    let mut affinity = 0u32;
    // SAFETY: read-only Win32 query into an initialized local `u32`.
    let query = unsafe {
        GetWindowDisplayAffinity(hwnd, &raw mut affinity)
            .map(|()| affinity)
            .map_err(|_| ())
    };
    #[cfg(test)]
    let query = query.map(|a| {
        if test_excluded_affinity_hwnds()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&(hwnd.0 as usize as u64))
        {
            windows::Win32::UI::WindowsAndMessaging::WDA_EXCLUDEFROMCAPTURE.0
        } else {
            a
        }
    });
    display_affinity_is_allowed(query)
}

/// Owning process and GUI thread of a Win32 `HWND`, recorded when a window capture starts so an `HWND` recycled to
/// another thread or process is treated as closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowIdentity {
    pub pid: u32,
    pub tid: u32,
}

/// Returns the owning `(pid, tid)` for a live `HWND`, or `None` if the handle is invalid or closed.
pub(crate) fn window_identity(hwnd: HWND) -> Option<WindowIdentity> {
    if hwnd.0.is_null() {
        return None;
    }
    // SAFETY: read-only queries on a handle that may have closed.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return None;
        }
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(hwnd, Some(&raw mut pid));
        if tid == 0 || pid == 0 {
            return None;
        }
        Some(WindowIdentity { pid, tid })
    }
}

/// Returns `true` only when `current` matches the recorded `expected` `(pid, tid)`.
pub(crate) fn window_matches_identity(
    current: Option<WindowIdentity>,
    expected: WindowIdentity,
) -> bool {
    current == Some(expected)
}

/// Returns the window's extended frame bounds (fallback `GetWindowRect`), or `None` only when both queries fail.
/// Empty (`0x0`) rectangles are preserved as `Some(...)` so visible zero-sized helper windows do not fail closed
/// during occlusion walks; callers requiring a non-empty target rect must reject `rect.is_empty()`.
pub(crate) fn window_extended_rect(hwnd: HWND) -> Option<ScreenRect> {
    let mut dwm_bounds = RECT::default();
    // SAFETY: read-only geometry queries into initialized stack `RECT`s.
    unsafe {
        let dwm_ok = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut dwm_bounds).cast(),
            size_of::<RECT>() as u32,
        )
        .is_ok();
        let dwm_rect = ScreenRect::from_rect(dwm_bounds);
        if dwm_ok && !dwm_rect.is_empty() {
            return Some(dwm_rect);
        }
        let mut win_bounds = RECT::default();
        if GetWindowRect(hwnd, &raw mut win_bounds).is_ok() {
            return Some(ScreenRect::from_rect(win_bounds));
        }
        dwm_ok.then_some(dwm_rect)
    }
}

/// Returns the window's frame and client capture rectangle, cropped to even dimensions.
pub(crate) fn window_capture_geometry(hwnd: HWND) -> Option<CapturedWindowGeometry> {
    let Geometry {
        frame,
        client_origin,
        client_size,
    } = client_geometry(hwnd)?;
    let frame_rect = ScreenRect {
        left: frame.0,
        top: frame.1,
        right: frame.2,
        bottom: frame.3,
    };
    let frame_w = frame_rect.width();
    let frame_h = frame_rect.height();
    if frame_w < 2 || frame_h < 2 {
        return None;
    }
    if let Some(crop) = client_crop(frame, client_origin, client_size, (frame_w, frame_h)) {
        let left = frame_rect.left.checked_add(crop.x as i32)?;
        let top = frame_rect.top.checked_add(crop.y as i32)?;
        let right = left.checked_add(crop.width as i32)?;
        let bottom = top.checked_add(crop.height as i32)?;
        return Some(CapturedWindowGeometry {
            frame: frame_rect,
            capture: ScreenRect {
                left,
                top,
                right,
                bottom,
            },
            client_only: true,
        });
    }
    let width = frame_w & !1;
    let height = frame_h & !1;
    if width < 2 || height < 2 {
        return None;
    }
    Some(CapturedWindowGeometry {
        frame: frame_rect,
        capture: ScreenRect {
            left: frame_rect.left,
            top: frame_rect.top,
            right: frame_rect.left.checked_add(width as i32)?,
            bottom: frame_rect.top.checked_add(height as i32)?,
        },
        client_only: false,
    })
}

/// Returns `true` when `hwnd` (or `point` inside `hwnd`) is visible, not minimized/cloaked, and has no covering
/// top-level window above it in Z-order. Fails closed (`false`) if enumeration or rect queries fail.
pub(crate) fn is_window_unoccluded(target: HWND, point: Option<(i32, i32)>) -> bool {
    // SAFETY: read-only window state queries on a handle that may have closed.
    unsafe {
        if !IsWindow(Some(target)).as_bool()
            || !IsWindowVisible(target).as_bool()
            || IsIconic(target).as_bool()
            || is_window_cloaked(target)
        {
            return false;
        }
    }
    let Some(target_rect) = window_extended_rect(target) else {
        return false;
    };
    if target_rect.is_empty() {
        return false;
    }
    if let Some((px, py)) = point
        && !target_rect.contains_point(px, py)
    {
        return false;
    }

    #[derive(PartialEq, Eq)]
    enum EnumState {
        Searching,
        FoundTarget,
        Occluded,
    }

    struct Walk {
        target: HWND,
        target_rect: ScreenRect,
        point: Option<(i32, i32)>,
        state: EnumState,
    }

    unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` points to `Walk` on the stack for the duration of `EnumWindows`.
        let walk = unsafe { &mut *(data.0 as *mut Walk) };
        if hwnd == walk.target {
            walk.state = EnumState::FoundTarget;
            return BOOL(0);
        }
        // SAFETY: read-only queries on an enumerated top-level window handle.
        let above = unsafe {
            let mut class_buf = [0u16; 128];
            let class_len = GetClassNameW(hwnd, &mut class_buf).max(0) as usize;
            let class_slice = &class_buf[..class_len];
            let is_live_preview = eq_ascii_utf16(class_slice, "LivePreview");
            let is_tab_proxy =
                eq_ascii_utf16(class_slice, "Windows.Internal.Shell.TabProxyWindow");
            let visible = IsWindowVisible(hwnd).as_bool();
            let iconic = IsIconic(hwnd).as_bool();
            let cloaked = is_window_cloaked(hwnd);
            let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let click_through_mask = WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0;
            let click_through_overlay = (ex_style & click_through_mask) == click_through_mask;
            let need_rect = !is_live_preview
                && visible
                && !iconic
                && !cloaked
                && !click_through_overlay
                && !is_tab_proxy;
            let rect = if need_rect {
                window_extended_rect(hwnd)
            } else {
                None
            };
            AboveWindow {
                visible,
                iconic,
                cloaked,
                click_through_overlay,
                is_live_preview,
                is_tab_proxy,
                rect,
            }
        };
        if !check_occlusion(walk.target_rect, walk.point, &[above]) {
            walk.state = EnumState::Occluded;
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut walk = Walk {
        target,
        target_rect,
        point,
        state: EnumState::Searching,
    };
    // SAFETY: `walk` outlives the synchronous `EnumWindows` call.
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut walk as isize)) };
    walk.state == EnumState::FoundTarget
}

fn eq_ascii_utf16(utf16: &[u16], ascii: &str) -> bool {
    utf16.len() == ascii.len()
        && utf16
            .iter()
            .zip(ascii.bytes())
            .all(|(&ch, b)| ch == u16::from(b))
}

/// Returns `true` when `hwnd` or any visible child window carries `WS_EX_NOREDIRECTIONBITMAP` (DirectComposition /
/// UWP / Chromium surfaces where `BitBlt` returns solid black).
pub(crate) fn has_no_redirection_bitmap(hwnd: HWND) -> bool {
    // SAFETY: read-only style query on a window handle.
    let style = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 };
    if style & WS_EX_NOREDIRECTIONBITMAP.0 != 0 {
        return true;
    }
    unsafe extern "system" fn check_child(child: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` points to a stack `bool` alive during `EnumChildWindows`.
        let found = unsafe { &mut *(data.0 as *mut bool) };
        // SAFETY: read-only style/visibility queries.
        unsafe {
            if IsWindowVisible(child).as_bool()
                && (GetWindowLongW(child, GWL_EXSTYLE) as u32 & WS_EX_NOREDIRECTIONBITMAP.0) != 0
            {
                *found = true;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut found = false;
    // SAFETY: `found` outlives the synchronous `EnumChildWindows` call.
    let _ = unsafe { EnumChildWindows(Some(hwnd), Some(check_child), LPARAM(&raw mut found as isize)) };
    found
}

/// Returns the monitor's virtual-desktop rectangle in physical pixels.
pub(crate) fn monitor_rect(monitor: HMONITOR) -> Option<ScreenRect> {
    if monitor.0.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a sized `MONITORINFO` out-structure.
    if !unsafe { GetMonitorInfoW(monitor, &raw mut info) }.as_bool() {
        return None;
    }
    let rect = ScreenRect::from_rect(info.rcMonitor);
    (!rect.is_empty()).then_some(rect)
}

/// Returns a snapshot of the visible system pointer when it lies inside `capture_rect` and `hwnd` is not covered at
/// that point. Callers draw the returned snapshot directly so the check and draw see the same cursor state.
pub(crate) fn cursor_over_unoccluded_window(
    hwnd: HWND,
    capture_rect: ScreenRect,
) -> Option<CapturedCursor> {
    let cursor = current_cursor()?;
    if !capture_rect.contains_point(cursor.position.0, cursor.position.1) {
        return None;
    }
    is_window_unoccluded(hwnd, Some(cursor.position)).then_some(cursor)
}

/// Draws a previously captured cursor snapshot onto `dc` relative to `origin` without leaking any GDI handles.
pub(crate) fn draw_captured_cursor_on_dc(
    dc: HDC,
    cursor: CapturedCursor,
    origin: (i32, i32),
) -> bool {
    // SAFETY: any bitmaps returned by `GetIconInfo` are deleted before returning.
    unsafe {
        let mut icon_info = ICONINFO::default();
        let hotspot = if GetIconInfo(cursor.icon, &raw mut icon_info).is_ok() {
            if !icon_info.hbmMask.is_invalid() {
                let _ = DeleteObject(icon_info.hbmMask.into());
            }
            if !icon_info.hbmColor.is_invalid() {
                let _ = DeleteObject(icon_info.hbmColor.into());
            }
            (icon_info.xHotspot, icon_info.yHotspot)
        } else {
            (0, 0)
        };
        let (x, y) = pointer_origin(cursor.position, hotspot, origin);
        DrawIconEx(dc, x, y, cursor.icon, 0, 0, 0, None, DI_NORMAL).is_ok()
    }
}

/// Draws the current visible system pointer onto `dc` relative to `origin` without leaking any GDI handles.
pub(crate) fn draw_cursor_on_dc(dc: HDC, origin: (i32, i32)) -> bool {
    let Some(cursor) = current_cursor() else {
        return false;
    };
    draw_captured_cursor_on_dc(dc, cursor, origin)
}

/// RAII wrapper around a window or screen `HDC` returned by `GetDC`.
struct WindowDc {
    hwnd: Option<HWND>,
    dc: HDC,
}

impl WindowDc {
    fn acquire(hwnd: Option<HWND>) -> Option<Self> {
        // SAFETY: `GetDC(None)` acquires the screen DC; `GetDC(Some(hwnd))` acquires `hwnd`'s client DC.
        let dc = unsafe { GetDC(hwnd) };
        if dc.is_invalid() {
            None
        } else {
            Some(Self { hwnd, dc })
        }
    }
}

impl Drop for WindowDc {
    fn drop(&mut self) {
        // SAFETY: balances `GetDC` with the same `hwnd`.
        unsafe {
            let _ = ReleaseDC(self.hwnd, self.dc);
        }
    }
}

/// Owns a memory `HDC` and a top-down 32bpp BGRA `HBITMAP` selected into it. Always deselects and deletes both
/// handles on drop.
pub(crate) struct MemDib {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl MemDib {
    pub(crate) fn new(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(Error::invalid("GDI capture dimensions must be nonzero"));
        }
        let byte_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| Error::invalid("GDI capture buffer overflow"))?;
        let _ = byte_len;
        let bi_width =
            i32::try_from(width).map_err(|_| Error::invalid("GDI width overflow"))?;
        let bi_height = i32::try_from(height)
            .ok()
            .and_then(i32::checked_neg)
            .ok_or_else(|| Error::invalid("GDI height overflow"))?;
        // SAFETY: creates a memory DC compatible with the screen and a top-down 32bpp DIB section; on any error all
        // previously allocated handles are freed before returning.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(Error::unavailable("CreateCompatibleDC failed"));
            }
            let mut header = BITMAPINFO::default();
            header.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            header.bmiHeader.biWidth = bi_width;
            header.bmiHeader.biHeight = bi_height;
            header.bmiHeader.biPlanes = 1;
            header.bmiHeader.biBitCount = 32;
            header.bmiHeader.biCompression = BI_RGB.0;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bitmap = match CreateDIBSection(
                Some(dc),
                &raw const header,
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            ) {
                Ok(bitmap) if !bitmap.is_invalid() && !bits.is_null() => bitmap,
                _ => {
                    let _ = DeleteDC(dc);
                    return Err(Error::unavailable("CreateDIBSection failed"));
                }
            };
            let old = SelectObject(dc, bitmap.into());
            if old.is_invalid() {
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                return Err(Error::unavailable("SelectObject failed"));
            }
            Ok(Self {
                dc,
                bitmap,
                old,
                bits: bits.cast::<u8>(),
                width,
                height,
            })
        }
    }

    pub(crate) fn ensure(slot: &mut Option<Self>, width: u32, height: u32) -> Result<&mut Self> {
        let reuse = slot
            .as_ref()
            .is_some_and(|dib| dib.width == width && dib.height == height);
        if !reuse {
            *slot = None;
            *slot = Some(Self::new(width, height)?);
        }
        slot.as_mut()
            .ok_or_else(|| Error::unavailable("GDI DIB unavailable"))
    }

    pub(crate) fn byte_len(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }

    pub(crate) fn zero(&mut self) {
        // SAFETY: `self.bits` points to `self.byte_len()` writable bytes owned by `self.bitmap`.
        unsafe {
            std::ptr::write_bytes(self.bits, 0, self.byte_len());
        }
    }

    pub(crate) fn pixels(&self) -> &[u8] {
        // SAFETY: `self.bits` is valid for `self.byte_len()` bytes while `self.bitmap` is alive.
        unsafe { std::slice::from_raw_parts(self.bits, self.byte_len()) }
    }
}

impl Drop for MemDib {
    fn drop(&mut self) {
        // SAFETY: deselects the owned DIB before deleting the bitmap and its memory DC.
        unsafe {
            let _ = SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Captures one display frame via GDI `BitBlt(SRCCOPY | CAPTUREBLT)` into `dib`, copying pixels into `out` to
/// reuse pooled buffers without per-frame heap allocations.
pub(crate) fn capture_display_bitblt_into(
    monitor: HMONITOR,
    draw_cursor: bool,
    dib: &mut Option<MemDib>,
    out: &mut Vec<u8>,
) -> Result<(u32, u32)> {
    let rect = monitor_rect(monitor)
        .ok_or_else(|| Error::unavailable("Selected display is no longer available"))?;
    let width = rect.width();
    let height = rect.height();
    if width < 2 || height < 2 {
        return Err(Error::unavailable("Selected display has no size"));
    }
    let screen = WindowDc::acquire(None)
        .ok_or_else(|| Error::unavailable("Could not acquire screen DC"))?;
    let target = MemDib::ensure(dib, width, height)?;
    // SAFETY: full-rect `SRCCOPY | CAPTUREBLT` overwrites every pixel of `target.dc`.
    let blt = unsafe {
        BitBlt(
            target.dc,
            0,
            0,
            width as i32,
            height as i32,
            Some(screen.dc),
            rect.left,
            rect.top,
            SRCCOPY | CAPTUREBLT,
        )
    };
    drop(screen);
    blt.map_err(|e| Error::unavailable(format!("GDI display BitBlt failed: {e}")))?;
    if draw_cursor {
        let _ = draw_cursor_on_dc(target.dc, (rect.left, rect.top));
    }
    out.clear();
    out.extend_from_slice(target.pixels());
    Ok((width, height))
}

/// Captures one display frame via GDI `BitBlt(SRCCOPY | CAPTUREBLT)` into `dib`.
pub(crate) fn capture_display_bitblt(
    monitor: HMONITOR,
    draw_cursor: bool,
    dib: &mut Option<MemDib>,
) -> Result<(Vec<u8>, u32, u32)> {
    let mut out = Vec::new();
    let (width, height) = capture_display_bitblt_into(monitor, draw_cursor, dib, &mut out)?;
    Ok((out, width, height))
}

/// Zeroes a reused [`MemDib`] and copies `(width, height)` from `src_dc` via `BitBlt(SRCCOPY)`.
///
/// Zeroing before `BitBlt` guarantees that pixels outside `src_dc`'s backing bounds (e.g. a DPI-virtualized logical
/// window DC smaller than the physical capture size, or a clipped region) never retain stale pixels or cursor trails.
fn bitblt_window_dc_into_dib(
    target: &mut MemDib,
    src_dc: HDC,
    width: u32,
    height: u32,
) -> Result<()> {
    target.zero();
    // SAFETY: `target.dc` is owned by this thread and `src_dc` is live for this call.
    unsafe {
        BitBlt(
            target.dc,
            0,
            0,
            width as i32,
            height as i32,
            Some(src_dc),
            0,
            0,
            SRCCOPY,
        )
    }
    .map_err(|e| Error::unavailable(format!("GDI window BitBlt failed: {e}")))
}

/// Captures an uncovered window's client area via GDI `BitBlt(SRCCOPY)` into `out`, with before-and-after occlusion
/// and geometry verification so another window's pixels can never be leaked. Also reports whether the captured window
/// pixels were all black *before* any cursor was drawn on top.
pub(crate) fn capture_window_bitblt_into_checked(
    hwnd: HWND,
    draw_cursor: bool,
    dib: &mut Option<MemDib>,
    out: &mut Vec<u8>,
) -> Result<(u32, u32, bool)> {
    if !window_display_affinity_allowed(hwnd) {
        return Err(Error::unavailable("window does not allow screen capture"));
    }
    if !is_window_unoccluded(hwnd, None) {
        return Err(Error::unavailable("window is covered"));
    }
    if has_no_redirection_bitmap(hwnd) {
        return Err(Error::unavailable("window has no GDI redirection bitmap"));
    }
    let geom_before = window_capture_geometry(hwnd)
        .ok_or_else(|| Error::unavailable("window geometry unavailable"))?;
    if !geom_before.client_only {
        return Err(Error::unavailable("window has no client area for BitBlt"));
    }
    let width = geom_before.capture.width();
    let height = geom_before.capture.height();
    let win_dc = WindowDc::acquire(Some(hwnd))
        .ok_or_else(|| Error::unavailable("Could not acquire window DC"))?;
    let target = MemDib::ensure(dib, width, height)?;
    let blt = bitblt_window_dc_into_dib(target, win_dc.dc, width, height);
    drop(win_dc);
    blt?;
    if !window_display_affinity_allowed(hwnd)
        || !is_window_unoccluded(hwnd, None)
        || window_capture_geometry(hwnd) != Some(geom_before)
    {
        return Err(Error::unavailable(
            "window moved or became covered during BitBlt",
        ));
    }
    let content_black = is_all_black_bgra(target.pixels(), width, height);
    if draw_cursor
        && let Some(cursor) = cursor_over_unoccluded_window(hwnd, geom_before.capture)
    {
        let _ = draw_captured_cursor_on_dc(
            target.dc,
            cursor,
            (geom_before.capture.left, geom_before.capture.top),
        );
    }
    out.clear();
    out.extend_from_slice(target.pixels());
    Ok((width, height, content_black))
}

/// Captures an uncovered window's client area via GDI `BitBlt(SRCCOPY)` into `out`, with before-and-after occlusion
/// and geometry verification so another window's pixels can never be leaked.
pub(crate) fn capture_window_bitblt_into(
    hwnd: HWND,
    draw_cursor: bool,
    dib: &mut Option<MemDib>,
    out: &mut Vec<u8>,
) -> Result<(u32, u32)> {
    let (width, height, _) = capture_window_bitblt_into_checked(hwnd, draw_cursor, dib, out)?;
    Ok((width, height))
}

/// Captures an uncovered window's client area via GDI `BitBlt(SRCCOPY)` with before-and-after occlusion and geometry
/// verification so another window's pixels can never be leaked.
pub(crate) fn capture_window_bitblt(
    hwnd: HWND,
    draw_cursor: bool,
    dib: &mut Option<MemDib>,
) -> Result<(Vec<u8>, u32, u32)> {
    let mut out = Vec::new();
    let (width, height) = capture_window_bitblt_into(hwnd, draw_cursor, dib, &mut out)?;
    Ok((out, width, height))
}

/// Why a `PrintWindow` attempt did not produce a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PrintWindowError {
    InvalidWindow,
    DisplayAffinity,
    Hung,
    TimedOut,
    Cancelled,
    Failed,
}

struct PrintJob {
    hwnd: usize,
    width: u32,
    height: u32,
    capture_rect: ScreenRect,
    client_only: bool,
    draw_cursor: bool,
    out: Vec<u8>,
    _guard: InFlightGuard,
    reply: mpsc::SyncSender<std::result::Result<(Vec<u8>, bool), PrintWindowError>>,
}

/// Owning duplicated `HDESK` handle safe to send across threads.
///
/// Duplicates the caller thread's desktop via `DuplicateHandle` so a spawned or detached worker thread can still call
/// `SetThreadDesktop` even if the creator has already closed a transient custom desktop handle.
pub(crate) struct ThreadDesktop {
    source_raw: usize,
    owned: usize,
}

impl ThreadDesktop {
    /// Captures and duplicates the calling thread's current desktop handle.
    pub(crate) fn current() -> Self {
        // SAFETY: `GetThreadDesktop` returns a non-owning handle valid for this thread.
        let Ok(src) = (unsafe { GetThreadDesktop(GetCurrentThreadId()) }) else {
            return Self {
                source_raw: 0,
                owned: 0,
            };
        };
        Self::from_handle(src)
    }

    fn from_handle(src: HDESK) -> Self {
        if src.is_invalid() {
            return Self {
                source_raw: 0,
                owned: 0,
            };
        }
        let mut dup = HANDLE::default();
        // SAFETY: `src` is a live desktop handle in this process; the duplicate is closed by `CloseDesktop` on drop.
        let ok = unsafe {
            let proc = GetCurrentProcess();
            DuplicateHandle(
                proc,
                HANDLE(src.0),
                proc,
                &raw mut dup,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
        };
        Self {
            source_raw: src.0 as usize,
            owned: if ok.is_ok() { dup.0 as usize } else { 0 },
        }
    }

    /// Creates another owning duplicate of this desktop handle for a newly spawned helper thread.
    pub(crate) fn try_clone(&self) -> Self {
        if self.owned == 0 {
            return Self {
                source_raw: 0,
                owned: 0,
            };
        }
        let mut cloned = Self::from_handle(HDESK(self.owned as _));
        cloned.source_raw = self.source_raw;
        cloned
    }

    /// Attaches the current worker thread to this desktop if it differs from the thread's current desktop.
    ///
    /// Keep the returned [`AttachedDesktop`] alive until the worker thread exits so the thread restores its previous
    /// desktop before closing the duplicated desktop handle.
    pub(crate) fn attach(mut self) -> AttachedDesktop {
        let current = unsafe { GetThreadDesktop(GetCurrentThreadId()) }.ok();
        let current_raw = current.map_or(0, |h| h.0 as usize);
        if self.owned != 0 && self.source_raw != 0 && current_raw != self.source_raw {
            // SAFETY: fresh worker thread with no windows or hooks yet; switches to the duplicated desktop.
            if unsafe { SetThreadDesktop(HDESK(self.owned as _)) }.is_ok() {
                let owned = std::mem::take(&mut self.owned);
                return AttachedDesktop {
                    owned,
                    previous: current_raw,
                };
            }
        }
        // Already on the same desktop (or switch skipped): drop `self` immediately to close the duplicate handle.
        drop(self);
        AttachedDesktop {
            owned: 0,
            previous: 0,
        }
    }
}

impl Drop for ThreadDesktop {
    fn drop(&mut self) {
        if self.owned != 0 {
            // SAFETY: `self.owned` is a duplicated desktop handle not attached to any thread.
            unsafe {
                let _ = CloseDesktop(HDESK(self.owned as _));
            }
            self.owned = 0;
        }
    }
}

/// Guard returned by [`ThreadDesktop::attach`]; restores the worker thread's previous desktop before closing the
/// duplicated `HDESK` handle.
pub(crate) struct AttachedDesktop {
    owned: usize,
    previous: usize,
}

impl Drop for AttachedDesktop {
    fn drop(&mut self) {
        if self.previous != 0 {
            // SAFETY: restores the worker thread's original desktop so `CloseDesktop` below succeeds cleanly.
            unsafe {
                let _ = SetThreadDesktop(HDESK(self.previous as _));
            }
            self.previous = 0;
        }
        if self.owned != 0 {
            // SAFETY: `self.owned` is a duplicated desktop handle no longer attached to this thread.
            unsafe {
                let _ = CloseDesktop(HDESK(self.owned as _));
            }
            self.owned = 0;
        }
    }
}

/// Dedicated worker thread for `PrintWindow` with bounded timeouts.
///
/// The worker thread owns its `MemDib` (`HDC` + `HBITMAP`), so after a timeout nothing else can free or reuse the
/// bitmap while the abandoned `PrintWindow` call may still write into it. A per-`HWND` in-flight registry prevents
/// starting another thread while a call for that window is still hung.
pub(crate) struct PrintWindowWorker {
    desktop: ThreadDesktop,
    tx: Option<mpsc::SyncSender<PrintJob>>,
    thread: Option<JoinHandle<()>>,
}

impl PrintWindowWorker {
    pub(crate) fn new() -> Self {
        Self {
            desktop: ThreadDesktop::current(),
            tx: None,
            thread: None,
        }
    }

    fn ensure_thread(&mut self) -> std::result::Result<&mpsc::SyncSender<PrintJob>, PrintWindowError> {
        if self.tx.is_none() {
            let (tx, rx) = mpsc::sync_channel::<PrintJob>(0);
            let desktop = self.desktop.try_clone();
            let thread = std::thread::Builder::new()
                .name("dc-media-printwindow".into())
                .spawn(move || run_print_window_thread(desktop, rx))
                .map_err(|_| PrintWindowError::Failed)?;
            self.tx = Some(tx);
            self.thread = Some(thread);
        }
        self.tx.as_ref().ok_or(PrintWindowError::Failed)
    }

    /// Runs `PrintWindow` for `hwnd` on the dedicated worker thread with `timeout`, copying into `out` and polling
    /// `stop` every 20 ms so stopping a share returns promptly even while `PrintWindow` hangs. Also reports whether
    /// the captured window pixels were all black *before* any cursor was drawn on top.
    pub(crate) fn capture_into_checked(
        &mut self,
        hwnd: HWND,
        draw_cursor: bool,
        timeout: Duration,
        stop: &AtomicBool,
        out: Vec<u8>,
    ) -> std::result::Result<(Vec<u8>, u32, u32, bool), PrintWindowError> {
        if stop.load(Ordering::Acquire) {
            return Err(PrintWindowError::Cancelled);
        }
        // SAFETY: validates the handle before queuing work.
        if !unsafe { IsWindow(Some(hwnd)).as_bool() } {
            return Err(PrintWindowError::InvalidWindow);
        }
        if !window_display_affinity_allowed(hwnd) {
            return Err(PrintWindowError::DisplayAffinity);
        }
        let geom = window_capture_geometry(hwnd).ok_or(PrintWindowError::InvalidWindow)?;
        let width = geom.capture.width();
        let height = geom.capture.height();
        let Some(guard) = InFlightGuard::try_acquire(hwnd) else {
            return Err(PrintWindowError::Hung);
        };
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let job = PrintJob {
            hwnd: hwnd.0 as usize,
            width,
            height,
            capture_rect: geom.capture,
            client_only: geom.client_only,
            draw_cursor,
            out,
            _guard: guard,
            reply: reply_tx,
        };
        let tx = self.ensure_thread()?;
        if tx.send(job).is_err() {
            self.tx = None;
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
            return Err(PrintWindowError::Failed);
        }
        let deadline = Instant::now() + timeout;
        loop {
            if stop.load(Ordering::Acquire) {
                // Abandon the stuck thread without joining or touching its owned DC/bitmap; its `InFlightGuard`
                // stays active until `PrintWindow` returns.
                self.tx = None;
                let _ = self.thread.take();
                return Err(PrintWindowError::Cancelled);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.tx = None;
                let _ = self.thread.take();
                return Err(PrintWindowError::TimedOut);
            }
            match reply_rx.recv_timeout(remaining.min(Duration::from_millis(20))) {
                Ok(Ok((bgra, content_black))) => {
                    if stop.load(Ordering::Acquire) {
                        return Err(PrintWindowError::Cancelled);
                    }
                    if !window_display_affinity_allowed(hwnd) {
                        return Err(PrintWindowError::DisplayAffinity);
                    }
                    return Ok((bgra, width, height, content_black));
                }
                Ok(Err(err)) => return Err(err),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    self.tx = None;
                    if let Some(handle) = self.thread.take() {
                        let _ = handle.join();
                    }
                    return Err(PrintWindowError::Failed);
                }
            }
        }
    }

    /// Runs `PrintWindow` for `hwnd` on the dedicated worker thread with `timeout`, copying into `out` and polling
    /// `stop` every 20 ms so stopping a share returns promptly even while `PrintWindow` hangs.
    pub(crate) fn capture_into(
        &mut self,
        hwnd: HWND,
        draw_cursor: bool,
        timeout: Duration,
        stop: &AtomicBool,
        out: Vec<u8>,
    ) -> std::result::Result<(Vec<u8>, u32, u32), PrintWindowError> {
        let (bgra, width, height, _) =
            self.capture_into_checked(hwnd, draw_cursor, timeout, stop, out)?;
        Ok((bgra, width, height))
    }

    /// Runs `PrintWindow` for `hwnd` on the dedicated worker thread with `timeout`.
    pub(crate) fn capture(
        &mut self,
        hwnd: HWND,
        draw_cursor: bool,
        timeout: Duration,
    ) -> std::result::Result<(Vec<u8>, u32, u32), PrintWindowError> {
        let never_stop = AtomicBool::new(false);
        self.capture_into(hwnd, draw_cursor, timeout, &never_stop, Vec::new())
    }
}

impl Drop for PrintWindowWorker {
    fn drop(&mut self) {
        self.tx = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn run_print_window_thread(desktop: ThreadDesktop, rx: mpsc::Receiver<PrintJob>) {
    let _desktop = desktop.attach();
    let mut dib: Option<MemDib> = None;
    while let Ok(mut job) = rx.recv() {
        let hwnd = HWND(job.hwnd as _);
        let result = match MemDib::ensure(&mut dib, job.width, job.height) {
            Ok(target) => {
                target.zero();
                let flags = PW_RENDERFULLCONTENT
                    | if job.client_only {
                        PW_CLIENTONLY.0
                    } else {
                        0
                    };
                // SAFETY: `target.dc` is exclusively owned by this thread and lives until after `PrintWindow` returns.
                let ok = unsafe {
                    PrintWindow(
                        hwnd,
                        target.dc,
                        windows::Win32::Storage::Xps::PRINT_WINDOW_FLAGS(flags),
                    )
                    .as_bool()
                };
                if ok {
                    let content_black = is_all_black_bgra(target.pixels(), job.width, job.height);
                    if job.draw_cursor
                        && let Some(cursor) = cursor_over_unoccluded_window(hwnd, job.capture_rect)
                    {
                        let _ = draw_captured_cursor_on_dc(
                            target.dc,
                            cursor,
                            (job.capture_rect.left, job.capture_rect.top),
                        );
                    }
                    let mut out = std::mem::take(&mut job.out);
                    out.clear();
                    out.extend_from_slice(target.pixels());
                    Ok((out, content_black))
                } else {
                    Err(PrintWindowError::Failed)
                }
            }
            Err(_) => Err(PrintWindowError::Failed),
        };
        // Free the window before the answer: the caller may ask for its next picture right away.
        drop(job._guard);
        let abandoned = job.reply.send(result).is_err();
        if abandoned {
            // Caller timed out and detached this thread: drop the owned DIB and exit cleanly.
            break;
        }
    }
    drop(dib);
}

/// One-shot `PrintWindow` helper for picker thumbnails. Joins and frees all GDI handles before returning on success
/// or failure; detaches cleanly on timeout.
pub(crate) fn print_window_once(
    hwnd: HWND,
    timeout: Duration,
) -> std::result::Result<(Vec<u8>, u32, u32), PrintWindowError> {
    let mut worker = PrintWindowWorker::new();
    worker.capture(hwnd, false, timeout)
}

#[cfg(test)]
pub(crate) fn is_print_window_in_flight(hwnd: HWND) -> bool {
    let key = hwnd.0 as usize as u64;
    in_flight_print_windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&key)
}

#[cfg(test)]
pub(crate) fn process_gdi_object_count() -> u32 {
    use windows::Win32::System::Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources};
    // SAFETY: read-only GDI handle count query for this process.
    unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) }
}

/// RAII guard marking a test window as `WDA_EXCLUDEFROMCAPTURE` (using the real Win32 API when DWM allows it, and
/// falling back to the `#[cfg(test)]` affinity override on DWM-less private hidden desktops so affinity rejection
/// tests always execute their rejection assertions).
#[cfg(test)]
pub(crate) struct TestDisplayAffinityGuard {
    hwnd_raw: u64,
    used_override: bool,
}

#[cfg(test)]
impl TestDisplayAffinityGuard {
    pub(crate) fn exclude(hwnd: HWND) -> Self {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
        };
        let hwnd_raw = hwnd.0 as usize as u64;
        // SAFETY: sets display affinity on a test window owned by this process.
        let real_ok = unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.is_ok();
        let used_override = !real_ok;
        if used_override {
            test_excluded_affinity_hwnds()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(hwnd_raw);
        }
        Self {
            hwnd_raw,
            used_override,
        }
    }
}

#[cfg(test)]
impl Drop for TestDisplayAffinityGuard {
    fn drop(&mut self) {
        if self.used_override {
            test_excluded_affinity_hwnds()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&self.hwnd_raw);
        }
    }
}

#[cfg(test)]
pub(crate) fn gdi_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::Instant;
    use windows::Win32::{
        Foundation::{COLORREF, WPARAM},
        Graphics::Gdi::{
            BeginPaint, CreateSolidBrush, EndPaint, FillRect, PAINTSTRUCT, UpdateWindow,
        },
        System::{
            StationsAndDesktops::{CloseDesktop, CreateDesktopW},
            Threading::{GR_GDIOBJECTS, GetCurrentProcess, GetGuiResources},
        },
        UI::WindowsAndMessaging::{
            CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow,
            DispatchMessageW, GetWindowLongPtrW, HWND_BOTTOM, HWND_TOP, MSG, PM_REMOVE,
            PeekMessageW, RegisterClassW, SW_MINIMIZE, SW_RESTORE, SW_SHOWNA, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos,
            ShowWindow, TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WINDOW_EX_STYLE,
            WM_PAINT, WNDCLASSW, WS_POPUP,
        },
    };
    use windows::core::PCWSTR;

    /// Runs `f` on a fresh thread attached to a private hidden Win32 desktop so test windows never touch the real
    /// desktop.
    pub(crate) fn on_hidden_desktop<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let name: Vec<u16> = format!("gravecord-gdi-test-{}-{id}\0", std::process::id())
            .encode_utf16()
            .collect();
        // SAFETY: creates a private desktop that is never switched to.
        let desk = unsafe {
            CreateDesktopW(
                PCWSTR(name.as_ptr()),
                PCWSTR::null(),
                None,
                windows::Win32::System::StationsAndDesktops::DESKTOP_CONTROL_FLAGS(0),
                windows::Win32::Foundation::GENERIC_ALL.0,
                None,
            )
            .expect("CreateDesktopW")
        };
        let desk_raw = desk.0 as usize;
        let result = std::thread::Builder::new()
            .name("dc-media-hidden-desktop-test".into())
            .spawn(move || {
                // SAFETY: attaches this fresh thread to the private hidden desktop before any GUI call.
                unsafe {
                    SetThreadDesktop(HDESK(desk_raw as _)).expect("SetThreadDesktop");
                }
                f()
            })
            .expect("spawn hidden desktop test")
            .join();
        // SAFETY: the test thread exited, so we can close the desktop handle.
        unsafe {
            let _ = CloseDesktop(desk);
        }
        match result {
            Ok(val) => val,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    unsafe extern "system" fn solid_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        const WM_PRINTCLIENT: u32 = 0x0318;
        if msg == WM_PRINTCLIENT {
            // SAFETY: `wparam` is the target `HDC` supplied by `PrintWindow(PW_CLIENTONLY)`.
            unsafe {
                let dc = HDC(wparam.0 as _);
                let mut rc = RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &raw mut rc);
                let color = GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as u32;
                let brush = CreateSolidBrush(COLORREF(color));
                let _ = FillRect(dc, &raw const rc, brush);
                let _ = DeleteObject(brush.into());
            }
            return windows::Win32::Foundation::LRESULT(0);
        }
        if msg == WM_PAINT {
            // SAFETY: paints the full client rect with the COLORREF stored in GWLP_USERDATA.
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &raw mut ps);
                let mut rc = RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &raw mut rc);
                let color = GetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                ) as u32;
                let brush = CreateSolidBrush(COLORREF(color));
                let _ = FillRect(dc, &raw const rc, brush);
                let _ = DeleteObject(brush.into());
                let _ = EndPaint(hwnd, &raw const ps);
            }
            return windows::Win32::Foundation::LRESULT(0);
        }
        // SAFETY: forwards all other messages to `DefWindowProcW`.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub(crate) struct SolidTestWindow {
        pub hwnd: HWND,
    }

    impl SolidTestWindow {
        /// Creates a popup window on the current (hidden) desktop filled with RGB `(r, g, b)`.
        pub(crate) fn new(
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            rgb: (u8, u8, u8),
            ex_style: WINDOW_EX_STYLE,
        ) -> Self {
            static CLASS_SEQ: AtomicU64 = AtomicU64::new(1);
            let seq = CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
            let class: Vec<u16> = format!("GravecordSolidTest_{}_{seq}\0", std::process::id())
                .encode_utf16()
                .collect();
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(solid_wnd_proc),
                lpszClassName: PCWSTR(class.as_ptr()),
                ..Default::default()
            };
            // SAFETY: registers a uniquely named window class and creates a test popup window on the hidden desktop.
            let hwnd = unsafe {
                let atom = RegisterClassW(&raw const wc);
                assert_ne!(atom, 0, "RegisterClassW failed");
                let hwnd = CreateWindowExW(
                    ex_style,
                    PCWSTR(class.as_ptr()),
                    PCWSTR::null(),
                    WS_POPUP,
                    x,
                    y,
                    w,
                    h,
                    None,
                    None,
                    None,
                    None,
                )
                .expect("CreateWindowExW");
                let colorref = u32::from(rgb.0) | (u32::from(rgb.1) << 8) | (u32::from(rgb.2) << 16);
                SetWindowLongPtrW(
                    hwnd,
                    windows::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
                    colorref as isize,
                );
                let _ = ShowWindow(hwnd, SW_SHOWNA);
                let _ = UpdateWindow(hwnd);
                hwnd
            };
            Self { hwnd }
        }

        pub(crate) fn pump(&self) {
            let mut msg = MSG::default();
            // SAFETY: drains queued messages on the current thread.
            unsafe {
                while PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&raw const msg);
                    let _ = DispatchMessageW(&raw const msg);
                }
            }
        }
    }

    impl Drop for SolidTestWindow {
        fn drop(&mut self) {
            // SAFETY: destroys the test window owned by this thread.
            unsafe {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }

    /// Hosts one or more [`SolidTestWindow`]s on a background message-pumping thread attached to the caller's hidden
    /// desktop, so `PrintWindow` (which synchronously sends `WM_PAINT`/`WM_PRINT` to the window's thread) can run
    /// from the test thread without deadlocking.
    pub(crate) struct PumpedWindowHost {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
        pub hwnds: Vec<HWND>,
    }

    pub(crate) struct TestWindowSpec {
        pub x: i32,
        pub y: i32,
        pub w: i32,
        pub h: i32,
        pub rgb: (u8, u8, u8),
        pub ex_style: WINDOW_EX_STYLE,
    }

    impl PumpedWindowHost {
        pub(crate) fn spawn(specs: Vec<TestWindowSpec>) -> Self {
            let desk = ThreadDesktop::current();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_worker = Arc::clone(&stop);
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Vec<usize>>(1);
            let thread = std::thread::Builder::new()
                .name("dc-media-test-win-pump".into())
                .spawn(move || {
                    let _desktop = desk.attach();
                    let windows: Vec<SolidTestWindow> = specs
                        .into_iter()
                        .map(|s| SolidTestWindow::new(s.x, s.y, s.w, s.h, s.rgb, s.ex_style))
                        .collect();
                    // Raise later windows above earlier ones so specs[last] sits on top.
                    for win in &windows {
                        // SAFETY: Z-order adjustment on our own test windows.
                        unsafe {
                            let _ = SetWindowPos(
                                win.hwnd,
                                Some(HWND_TOP),
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                            );
                        }
                        win.pump();
                    }
                    let handles = windows.iter().map(|w| w.hwnd.0 as usize).collect();
                    let _ = ready_tx.send(handles);
                    while !stop_worker.load(Ordering::Acquire) {
                        for win in &windows {
                            win.pump();
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    drop(windows);
                })
                .expect("spawn pumped window host");
            let hwnds = ready_rx
                .recv()
                .expect("window handles")
                .into_iter()
                .map(|raw| HWND(raw as _))
                .collect();
            Self {
                stop,
                thread: Some(thread),
                hwnds,
            }
        }
    }

    impl Drop for PumpedWindowHost {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn r(left: i32, top: i32, right: i32, bottom: i32) -> ScreenRect {
        ScreenRect {
            left,
            top,
            right,
            bottom,
        }
    }

    fn above_rect(rect: Option<ScreenRect>) -> AboveWindow {
        AboveWindow {
            visible: true,
            iconic: false,
            cloaked: false,
            click_through_overlay: false,
            is_live_preview: false,
            is_tab_proxy: false,
            rect,
        }
    }

    #[test]
    fn occlusion_rules_cover_all_cases_and_fail_closed() {
        let target = r(100, 100, 500, 400);
        // Uncovered.
        assert!(check_occlusion(target, None, &[]));
        // Full overlap above -> covered.
        assert!(!check_occlusion(target, None, &[above_rect(Some(r(0, 0, 800, 600)))]));
        // Partial overlap above -> covered.
        assert!(!check_occlusion(
            target,
            None,
            &[above_rect(Some(r(499, 399, 700, 600)))]
        ));
        // Disjoint window above -> uncovered.
        assert!(check_occlusion(
            target,
            None,
            &[above_rect(Some(r(500, 100, 700, 400)))]
        ));
        // Minimized above window -> ignored.
        assert!(check_occlusion(
            target,
            None,
            &[AboveWindow {
                iconic: true,
                ..above_rect(Some(target))
            }]
        ));
        // Cloaked above window -> ignored.
        assert!(check_occlusion(
            target,
            None,
            &[AboveWindow {
                cloaked: true,
                ..above_rect(Some(target))
            }]
        ));
        // Click-through overlay (WS_EX_NOACTIVATE | WS_EX_TRANSPARENT) -> ignored.
        assert!(check_occlusion(
            target,
            None,
            &[AboveWindow {
                click_through_overlay: true,
                ..above_rect(Some(target))
            }]
        ));
        // TabProxyWindow -> ignored.
        assert!(check_occlusion(
            target,
            None,
            &[AboveWindow {
                is_tab_proxy: true,
                ..above_rect(Some(target))
            }]
        ));
        // LivePreview above -> always covered.
        assert!(!check_occlusion(
            target,
            None,
            &[AboveWindow {
                is_live_preview: true,
                rect: None,
                ..above_rect(None)
            }]
        ));
        // Unreadable rect on visible non-ignored above window -> fail closed (covered).
        assert!(!check_occlusion(target, None, &[above_rect(None)]));
        // Point check: covered at point vs uncovered at point vs outside target.
        let half = above_rect(Some(r(100, 100, 300, 400)));
        assert!(!check_occlusion(target, Some((150, 150)), &[half]));
        assert!(check_occlusion(target, Some((350, 150)), &[half]));
        assert!(!check_occlusion(target, Some((50, 150)), &[]));
    }

    #[test]
    fn black_bgra_detection_distinguishes_black_from_color() {
        let green: Vec<u8> = [0, 255, 0, 255].repeat(4 * 2);
        assert!(!is_all_black_bgra(&green, 4, 2));

        let black_opaque: Vec<u8> = [0, 0, 0, 255].repeat(4 * 2);
        assert!(is_all_black_bgra(&black_opaque, 4, 2));
        let black_transparent = vec![0u8; 4 * 2 * 4];
        assert!(is_all_black_bgra(&black_transparent, 4, 2));
    }

    #[test]
    fn hidden_desktop_occlusion_cases_work_on_real_win32_windows() {
        on_hidden_desktop(|| {
            let target = SolidTestWindow::new(50, 50, 200, 200, (0, 200, 0), WS_EX_NOACTIVATE);
            target.pump();
            assert!(is_window_unoccluded(target.hwnd, None), "alone on desktop");

            // Window below target -> still unoccluded.
            let below = SolidTestWindow::new(50, 50, 200, 200, (200, 0, 0), WS_EX_NOACTIVATE);
            // SAFETY: moves `below` behind `target` in Z-order.
            unsafe {
                let _ = SetWindowPos(
                    below.hwnd,
                    Some(HWND_BOTTOM),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let _ = SetWindowPos(
                    target.hwnd,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            target.pump();
            assert!(is_window_unoccluded(target.hwnd, None), "covering window is below");

            // Partial overlap above target -> occluded.
            let partial = SolidTestWindow::new(200, 200, 150, 150, (0, 0, 200), WS_EX_NOACTIVATE);
            // SAFETY: puts `partial` above `target`.
            unsafe {
                let _ = SetWindowPos(
                    partial.hwnd,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            target.pump();
            assert!(
                !is_window_unoccluded(target.hwnd, None),
                "partial overlap above must occlude"
            );

            // Minimize the covering window -> target is unoccluded again.
            // SAFETY: minimizes our own test window.
            unsafe {
                let _ = ShowWindow(partial.hwnd, SW_MINIMIZE);
            }
            target.pump();
            assert!(
                is_window_unoccluded(target.hwnd, None),
                "minimized above window is ignored"
            );
            drop(partial);

            // Click-through overlay above target -> ignored (unoccluded).
            let overlay = SolidTestWindow::new(
                50,
                50,
                200,
                200,
                (255, 255, 0),
                WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            );
            // SAFETY: puts overlay above target.
            unsafe {
                let _ = SetWindowPos(
                    overlay.hwnd,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            target.pump();
            assert!(
                is_window_unoccluded(target.hwnd, None),
                "click-through overlay above is ignored"
            );
            drop(overlay);

            // Minimizing target itself -> occluded (not capturable via DXGI crop).
            // SAFETY: minimizes and restores our own test window.
            unsafe {
                let _ = ShowWindow(target.hwnd, SW_MINIMIZE);
            }
            target.pump();
            assert!(
                !is_window_unoccluded(target.hwnd, None),
                "minimized target is not unoccluded"
            );
            // SAFETY: restores target before teardown.
            unsafe {
                let _ = ShowWindow(target.hwnd, SW_RESTORE);
            }
        });
    }

    #[test]
    fn print_window_on_covered_window_returns_target_color_not_cover() {
        on_hidden_desktop(|| {
            // Green target window covered completely by a red opaque window on top.
            let host = PumpedWindowHost::spawn(vec![
                TestWindowSpec {
                    x: 40,
                    y: 40,
                    w: 160,
                    h: 120,
                    rgb: (0, 220, 0),
                    ex_style: WS_EX_NOACTIVATE,
                },
                TestWindowSpec {
                    x: 40,
                    y: 40,
                    w: 160,
                    h: 120,
                    rgb: (220, 0, 0),
                    ex_style: WS_EX_NOACTIVATE,
                },
            ]);
            let target = host.hwnds[0];
            assert!(!is_window_unoccluded(target, None));

            // Center pixel in BGRA must be green (G > 180, R < 40), never the red covering window. A window that has
            // not painted yet prints black.
            let deadline = Instant::now() + Duration::from_secs(5);
            let (b, g, r) = loop {
                let (bgra, w, h) =
                    print_window_once(target, PRINT_WINDOW_THUMBNAIL_TIMEOUT).expect("PrintWindow");
                assert_eq!((w, h), (160, 120));
                let center = ((h / 2) * w + (w / 2)) as usize * 4;
                let pixel = (bgra[center], bgra[center + 1], bgra[center + 2]);
                if pixel != (0, 0, 0) || Instant::now() >= deadline {
                    break pixel;
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            assert!(
                g > 180 && r < 40 && b < 40,
                "expected green target pixel, got BGRA=({b},{g},{r})"
            );
        });
    }

    #[test]
    fn display_affinity_window_is_rejected() {
        // Pure affinity gate fails closed on any non-zero affinity or query error.
        assert!(display_affinity_is_allowed(Ok(WDA_NONE.0)));
        assert!(!display_affinity_is_allowed(Ok(WDA_EXCLUDEFROMCAPTURE.0)));
        assert!(!display_affinity_is_allowed(Ok(WDA_MONITOR.0)));
        assert!(!display_affinity_is_allowed(Err(())));
        assert!(!window_display_affinity_allowed(HWND::default()));

        on_hidden_desktop(|| {
            let host = PumpedWindowHost::spawn(vec![TestWindowSpec {
                x: 40,
                y: 40,
                w: 120,
                h: 100,
                rgb: (0, 180, 180),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let win = host.hwnds[0];
            assert!(window_display_affinity_allowed(win));
            let _excluded = TestDisplayAffinityGuard::exclude(win);
            assert!(!window_display_affinity_allowed(win));
            assert_eq!(
                print_window_once(win, PRINT_WINDOW_THUMBNAIL_TIMEOUT),
                Err(PrintWindowError::DisplayAffinity)
            );
            let mut dib = None;
            assert!(capture_window_bitblt(win, false, &mut dib).is_err());
        });
    }

    #[test]
    fn hung_window_times_out_and_blocks_pileup_until_unhung() {
        on_hidden_desktop(|| {
            let desk = ThreadDesktop::current();
            let (ready_tx, ready_rx) = mpsc::channel::<usize>();
            let release = Arc::new(AtomicBool::new(false));
            let release_worker = Arc::clone(&release);

            // Spawn a separate thread on the same hidden desktop that creates a window and refuses to pump messages
            // until `release` is set (simulating a hung GUI thread).
            let owner = std::thread::spawn(move || {
                let _desktop = desk.attach();
                let win = SolidTestWindow::new(20, 20, 100, 80, (40, 40, 200), WS_EX_NOACTIVATE);
                win.pump();
                let _ = ready_tx.send(win.hwnd.0 as usize);
                while !release_worker.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                win.pump();
                drop(win);
            });

            let hwnd = HWND(ready_rx.recv().expect("hung window hwnd") as _);
            let mut worker = PrintWindowWorker::new();
            let started = Instant::now();
            let err = worker
                .capture(hwnd, false, Duration::from_millis(150))
                .expect_err("hung window must time out");
            let waited = started.elapsed();
            assert_eq!(err, PrintWindowError::TimedOut);
            assert!(
                waited >= Duration::from_millis(120) && waited < Duration::from_secs(2),
                "unexpected timeout duration: {waited:?}"
            );
            assert!(is_print_window_in_flight(hwnd));

            // Second attempt while still hung must fail immediately with `Hung` without spawning another thread.
            let second_start = Instant::now();
            let second = worker.capture(hwnd, false, Duration::from_secs(5));
            assert_eq!(second, Err(PrintWindowError::Hung));
            assert!(second_start.elapsed() < Duration::from_millis(50));

            // Unhang the window so the abandoned thread finishes and frees its DIB cleanly.
            release.store(true, Ordering::Release);
            owner.join().expect("owner thread");
            let cleanup_deadline = Instant::now() + Duration::from_secs(2);
            while is_print_window_in_flight(hwnd) && Instant::now() < cleanup_deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(
                !is_print_window_in_flight(hwnd),
                "in-flight flag should clear after abandoned PrintWindow returns"
            );
        });
    }

    #[test]
    fn repeated_print_window_thumbnails_do_not_leak_gdi_handles() {
        let _guard = gdi_test_lock();
        on_hidden_desktop(|| {
            let host = PumpedWindowHost::spawn(vec![TestWindowSpec {
                x: 30,
                y: 30,
                w: 160,
                h: 120,
                rgb: (20, 160, 220),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let win = host.hwnds[0];
            // Warm up once so any lazy one-time Win32 GDI state is initialized.
            let _ = print_window_once(win, PRINT_WINDOW_THUMBNAIL_TIMEOUT).expect("warmup");
            // SAFETY: read-only GDI handle count query for this process.
            let before = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
            for _ in 0..80 {
                let (bgra, w, h) = print_window_once(win, PRINT_WINDOW_THUMBNAIL_TIMEOUT)
                    .expect("PrintWindow iteration");
                assert_eq!((w, h), (160, 120));
                assert!(!is_all_black_bgra(&bgra, w, h));
            }
            // SAFETY: read-only GDI handle count query for this process.
            let after = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
            // Allow at most small ambient noise from unrelated parallel tests in the same process; any per-call leak
            // across 80 iterations would grow by at least +80 handles.
            assert!(
                after <= before + 16,
                "GDI handle count grew across 80 thumbnails: before={before}, after={after}"
            );
        });
    }

    #[test]
    fn zero_sized_visible_helper_window_above_does_not_falsely_occlude() {
        on_hidden_desktop(|| {
            let target = SolidTestWindow::new(50, 50, 200, 200, (0, 200, 0), WS_EX_NOACTIVATE);
            target.pump();
            let helper = SolidTestWindow::new(50, 50, 0, 0, (255, 0, 0), WS_EX_NOACTIVATE);
            // SAFETY: places the 0x0 helper window above `target` in Z-order.
            unsafe {
                let _ = SetWindowPos(
                    helper.hwnd,
                    Some(HWND_TOP),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            helper.pump();
            target.pump();

            let helper_rect = window_extended_rect(helper.hwnd)
                .expect("0x0 visible window must report Some(empty rect), not None");
            assert!(helper_rect.is_empty(), "expected empty rect, got {helper_rect:?}");
            assert!(
                is_window_unoccluded(target.hwnd, None),
                "0x0 visible helper window above target must not falsely report occlusion"
            );
            assert!(
                !is_window_unoccluded(helper.hwnd, None),
                "an empty target window itself must still be rejected"
            );
        });
    }

    #[test]
    fn window_identity_checks_both_pid_and_tid() {
        let expected = WindowIdentity { pid: 100, tid: 200 };
        assert!(window_matches_identity(Some(expected), expected));
        assert!(!window_matches_identity(
            Some(WindowIdentity { pid: 100, tid: 201 }),
            expected
        ));
        assert!(!window_matches_identity(
            Some(WindowIdentity { pid: 101, tid: 200 }),
            expected
        ));
        assert!(!window_matches_identity(None, expected));
    }

    #[test]
    fn draw_captured_cursor_uses_snapshot_position_not_live_cursor() {
        use windows::Win32::UI::WindowsAndMessaging::{HICON, IDC_ARROW, LoadCursorW};
        // SAFETY: loads the built-in system arrow cursor without creating a new handle that needs destroying.
        let hcursor = unsafe { LoadCursorW(None, IDC_ARROW) }.expect("LoadCursorW");
        let mut dib = MemDib::new(64, 64).expect("MemDib");
        dib.zero();
        let snapshot = CapturedCursor {
            position: (20, 20),
            icon: HICON(hcursor.0),
        };
        assert!(draw_captured_cursor_on_dc(dib.dc, snapshot, (0, 0)));
        assert!(
            dib.pixels().iter().any(|&b| b != 0),
            "expected cursor icon to paint onto MemDib at snapshot position"
        );
    }

    #[test]
    fn window_bitblt_clears_stale_pixels_outside_smaller_source_dc() {
        // Reproduces DPI-virtualized / clipped window BitBlt: a 40x40 logical source DC blitted into a reused
        // 120x120 physical `MemDib` must zero pixels outside (0..40, 0..40) instead of keeping stale pixels/cursors.
        let src = MemDib::new(40, 40).expect("source MemDib");
        // SAFETY: `src.bits` is valid for `src.byte_len()` writable bytes.
        let src_buf = unsafe { std::slice::from_raw_parts_mut(src.bits, src.byte_len()) };
        for px in src_buf.chunks_exact_mut(4) {
            px.copy_from_slice(&[0, 220, 0, 255]);
        }

        let mut target = MemDib::new(120, 120).expect("target MemDib");
        // Pre-fill the reused destination DIB with a bright magenta sentinel representing stale pixels / cursor trails.
        // SAFETY: `target.bits` is valid for `target.byte_len()` writable bytes.
        let dst_buf = unsafe { std::slice::from_raw_parts_mut(target.bits, target.byte_len()) };
        for px in dst_buf.chunks_exact_mut(4) {
            px.copy_from_slice(&[255, 0, 255, 255]);
        }

        bitblt_window_dc_into_dib(&mut target, src.dc, 120, 120).expect("bitblt_window_dc_into_dib");
        let pixels = target.pixels();
        let inside = (10 * 120 + 10) * 4;
        assert_eq!(
            &pixels[inside..inside + 3],
            &[0, 220, 0],
            "pixels inside source DC bounds should be copied"
        );
        let outside = (100 * 120 + 100) * 4;
        assert_eq!(
            &pixels[outside..outside + 4],
            &[0, 0, 0, 0],
            "stale pixels outside source DC bounds must be zeroed before BitBlt"
        );
    }

    #[test]
    fn thread_desktop_survives_creator_closing_transient_desktop_and_does_not_leak_handles() {
        use windows::Win32::System::{
            StationsAndDesktops::{GetUserObjectInformationW, UOI_NAME},
            Threading::GetProcessHandleCount,
        };

        fn desktop_name(hdesk: HDESK) -> String {
            let mut buf = [0u16; 128];
            let mut needed = 0u32;
            // SAFETY: reads the UTF-16 name of a live desktop handle into stack buffer.
            let ok = unsafe {
                GetUserObjectInformationW(
                    HANDLE(hdesk.0),
                    UOI_NAME,
                    Some(buf.as_mut_ptr().cast()),
                    (buf.len() * size_of::<u16>()) as u32,
                    Some(&raw mut needed),
                )
            };
            assert!(ok.is_ok(), "GetUserObjectInformationW failed");
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            String::from_utf16_lossy(&buf[..len])
        }

        // Verify that a `ThreadDesktop` captured on a transient hidden desktop remains usable on a worker thread
        // AFTER the creator closes its original `CreateDesktopW` handle.
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let expected_name = format!(
            "GravecordOwnedDesk_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let name_wide: Vec<u16> = expected_name.encode_utf16().chain([0]).collect();
        let captured = std::thread::spawn({
            let name_wide = name_wide.clone();
            move || {
                // SAFETY: creates a temporary hidden desktop, captures an owning `ThreadDesktop`, restores the
                // thread's original desktop, and immediately closes the original `CreateDesktopW` handle.
                unsafe {
                    let prev = GetThreadDesktop(GetCurrentThreadId()).expect("GetThreadDesktop");
                    let desk = CreateDesktopW(
                        PCWSTR(name_wide.as_ptr()),
                        PCWSTR::null(),
                        None,
                        windows::Win32::System::StationsAndDesktops::DESKTOP_CONTROL_FLAGS(0),
                        windows::Win32::Foundation::GENERIC_ALL.0,
                        None,
                    )
                    .expect("CreateDesktopW");
                    SetThreadDesktop(desk).expect("SetThreadDesktop custom");
                    let owned = ThreadDesktop::current();
                    SetThreadDesktop(prev).expect("restore prev desktop");
                    CloseDesktop(desk).expect("CloseDesktop original handle");
                    owned
                }
            }
        })
        .join()
        .expect("creator thread");

        let observed = std::thread::spawn(move || {
            let _attached = captured.attach();
            // SAFETY: reads the desktop the worker thread is now attached to.
            let now = unsafe { GetThreadDesktop(GetCurrentThreadId()).expect("worker desktop") };
            desktop_name(now)
        })
        .join()
        .expect("worker thread");
        assert_eq!(
            observed, expected_name,
            "worker thread must still attach to the transient desktop after creator closed its handle"
        );

        // Verify that duplicating the initial desktop closes cleanly via `CloseDesktop` (no leak on the normal path)
        // and that 500 capture/clone/attach/drop cycles do not leak kernel handles.
        let mut before = 0u32;
        // SAFETY: reads process handle count into initialized local.
        unsafe {
            GetProcessHandleCount(GetCurrentProcess(), &raw mut before).expect("handle count");
        }
        for _ in 0..500 {
            let d = ThreadDesktop::current();
            assert_ne!(d.owned, 0, "DuplicateHandle on current desktop should succeed");
            let c = d.try_clone();
            assert_ne!(c.owned, 0, "try_clone on ThreadDesktop should succeed");
            drop(d.attach());
            drop(c);
        }
        let mut after = 0u32;
        // SAFETY: reads process handle count into initialized local.
        unsafe {
            GetProcessHandleCount(GetCurrentProcess(), &raw mut after).expect("handle count");
        }
        // A per-iteration handle leak across 500 x 2 duplicates would grow by +1000 handles; the margin is for
        // unrelated tests running in parallel within the same test binary.
        assert!(
            after <= before + 400,
            "ThreadDesktop leaked kernel handles across 500 cycles: before={before}, after={after}"
        );
    }

    #[test]
    fn mem_dib_overflow_does_not_leak_gdi_handles() {
        let _guard = gdi_test_lock();
        let before = process_gdi_object_count();
        for _ in 0..50 {
            assert!(MemDib::new(0x8000_0000, 1).is_err());
            assert!(MemDib::new(1, 0x8000_0000).is_err());
        }
        let after = process_gdi_object_count();
        assert!(
            after <= before + 4,
            "MemDib overflow leaked GDI handles: before={before}, after={after}"
        );
    }
}
