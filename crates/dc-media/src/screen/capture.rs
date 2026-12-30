//! Windows Graphics Capture written directly over the `windows` crate: a free-threaded frame pool on a D3D11 device,
//! one staging texture, and tightly packed BGRA frames handed to a callback. Serein uses the `windows-capture` crate
//! (`crates/discord-voice/src/screen/capture_windows.rs`, MIT OR Apache-2.0) which needs `windows` 0.61; this does the
//! same job on 0.62 so the workspace keeps one version. The consent handling and the error wording are Serein's.
#![allow(unsafe_code)]

use super::SourceId;
use super::black_frame::{self, FrameClass, GPU_SAMPLE_HEIGHT, GPU_SAMPLE_WIDTH, ProbeOutcome};
use super::duplication::{self, Acquired, Duplicator, Method, Pointer};
use super::exclusive;
use super::gdi;
use super::worker::{ClosePolicy, SourceState, classify_source_state};
use crate::picture::pack_plane;
use crate::{Error, Layout, Picture, Result};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use std::sync::{
    Arc, Condvar, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{
            Direct3D11CaptureFramePool, GraphicsCaptureAccess, GraphicsCaptureAccessKind,
            GraphicsCaptureItem, GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus,
    System::DispatcherQueueController,
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_HEADER,
            DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_MODE_INFO,
            DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SDR_WHITE_LEVEL,
            DISPLAYCONFIG_SOURCE_DEVICE_NAME, DisplayConfigGetDeviceInfo,
            GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS, QueryDisplayConfig,
        },
        Foundation::{
            CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, GENERIC_ALL, HANDLE, HMODULE,
            HWND, LPARAM, LUID, RECT, S_OK,
        },
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
                D3D_FEATURE_LEVEL_11_1, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
                D3D11_SRV_DIMENSION_TEXTURE2D,
                Fxc::{D3DCOMPILE_IEEE_STRICTNESS, D3DCompile},
                ID3DBlob,
            },
            Direct3D11::*,
            Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            Dxgi::{
                Common::{
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601,
                    DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709, DXGI_FORMAT,
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_FORMAT_R8_UNORM,
                    DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_RATIONAL,
                    DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory1, DXGI_ERROR_WAS_STILL_DRAWING, IDXGIAdapter, IDXGIAdapter1,
                IDXGIDevice, IDXGIDevice3, IDXGIFactory1, IDXGIResource1,
            },
            Gdi::{
                EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
                MONITORINFO, MONITORINFOEXW, MonitorFromWindow,
            },
        },
        Media::MediaFoundation::{IMFDXGIDeviceManager, MFCreateDXGIDeviceManager},
        System::Com::CoIncrementMTAUsage,
        System::Threading::{CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects},
        System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT,
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            DispatcherQueueOptions,
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RO_INIT_MULTITHREADED, RoInitialize,
        },
        UI::WindowsAndMessaging::{
            DispatchMessageW, IsIconic, MSG, PM_REMOVE, PeekMessageW, TranslateMessage, WM_QUIT,
        },
    },
    core::{BOOL, IInspectable, IUnknown, Interface, PCSTR, PCWSTR},
};

const FRAME_POOL_LIMIT: usize = 2;
const POOL_BUFFERS: i32 = 4;
const MAX_NV12_SLOTS: usize = 6;
const MAX_VPIV_CACHE: usize = 4;
const CLOSE_WAIT_TIMEOUT_MS: u32 = 200;
const CLOSE_FLUSH_TIMEOUT: Duration = Duration::from_millis(50);
/// Discard an unconsumed VPE preview slot if it sat idle longer than this (e.g. across the 5-minute upload interval).
const PREVIEW_STALE_AGE: Duration = Duration::from_secs(2);

/// Whether zero-copy GPU WGC -> NV12 -> Media Foundation H.264 encoding is enabled (`GRAVECORD_GPU_ENCODE=0` forces
/// the CPU readback path for debugging or fallback).
pub(crate) fn gpu_encode_enabled() -> bool {
    std::env::var("GRAVECORD_GPU_ENCODE")
        .map(|value| value.trim() != "0")
        .unwrap_or(true)
}

/// Test and QA seam controlling forced capture fallback conditions (`GRAVECORD_FORCE_CAPTURE_FALLBACK`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct CapturePolicy {
    pub deny_wgc: bool,
    pub fail_duplication: bool,
    pub fail_gdi: bool,
    pub stale_wgc: bool,
    /// Not a seam: a clip recording, which only its owner sees ([`exclusive::window_gate`]).
    pub recording: bool,
    #[cfg(test)]
    pub simulate_wgc_silent: bool,
    #[cfg(test)]
    pub simulate_wgc_one_frame: bool,
    #[cfg(test)]
    pub simulate_wgc_black_cursor: bool,
    #[cfg(test)]
    pub simulate_wgc_refresh_fail: bool,
    #[cfg(test)]
    pub expected_window_identity: Option<gdi::WindowIdentity>,
}

impl CapturePolicy {
    pub(crate) fn parse(value: &str) -> Self {
        match value.trim() {
            "deny_wgc" => Self {
                deny_wgc: true,
                ..Self::default()
            },
            "deny_wgc_dxgi" => Self {
                deny_wgc: true,
                fail_duplication: true,
                ..Self::default()
            },
            "stale_wgc" => Self {
                stale_wgc: true,
                ..Self::default()
            },
            _ => Self::default(),
        }
    }

    pub(crate) fn from_env() -> Self {
        std::env::var("GRAVECORD_FORCE_CAPTURE_FALLBACK")
            .map(|value| Self::parse(&value))
            .unwrap_or_default()
    }
}

/// Parameters shared by capture startup helpers.
#[derive(Clone, Copy)]
pub(crate) struct StartParams {
    pub source: SourceId,
    pub cursor: bool,
    pub fps: u32,
    pub policy: CapturePolicy,
}

#[inline]
fn pack_luid(luid: LUID) -> u64 {
    ((luid.HighPart as u32 as u64) << 32) | (luid.LowPart as u64)
}

/// Aspect-preserving centered letterbox rectangle `(x, y, width, height)` matching [`crate::convert::to_yuv420_vec`].
pub(crate) fn letterbox_rect(
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> (u32, u32, u32, u32) {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return (0, 0, 0, 0);
    }
    let scale = (f64::from(dst_w) / f64::from(src_w)).min(f64::from(dst_h) / f64::from(src_h));
    let scaled_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, dst_w);
    let scaled_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, dst_h);
    let x = (dst_w - scaled_w) / 2;
    let y = (dst_h - scaled_h) / 2;
    (x, y, scaled_w, scaled_h)
}

unsafe fn com_refcount<T: Interface>(object: &T) -> u32 {
    let raw = object.as_raw();
    // SAFETY: every COM interface inherits `IUnknown` at vtable offset 0; AddRef + Release is a net no-op.
    unsafe {
        let vtable = object.assume_vtable::<IUnknown>();
        let _ = (vtable.AddRef)(raw);
        (vtable.Release)(raw)
    }
}

fn e_fail() -> windows::core::Error {
    windows::core::Error::from_hresult(windows::core::HRESULT(0x8000_4005_u32 as i32))
}

struct ClosingFrame(Option<windows::Graphics::Capture::Direct3D11CaptureFrame>);

impl ClosingFrame {
    fn as_ref(&self) -> Option<&windows::Graphics::Capture::Direct3D11CaptureFrame> {
        self.0.as_ref()
    }

    fn close_now(&mut self) {
        if let Some(frame) = self.0.take() {
            let _ = frame.Close();
        }
    }
}

impl Drop for ClosingFrame {
    fn drop(&mut self) {
        self.close_now();
    }
}

fn drain_latest<T>(mut next: impl FnMut() -> Option<T>) -> Option<T> {
    let mut latest = next()?;
    while let Some(newer) = next() {
        latest = newer;
    }
    Some(latest)
}

struct BufferPool {
    buffers: Mutex<Vec<Vec<u8>>>,
    closed: AtomicBool,
}

impl BufferPool {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            buffers: Mutex::new(Vec::with_capacity(FRAME_POOL_LIMIT)),
            closed: AtomicBool::new(false),
        })
    }

    fn take(&self, needed: usize) -> Vec<u8> {
        let mut buf = if self.closed.load(Ordering::Acquire) {
            Vec::new()
        } else {
            let mut pool = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(index) = pool.iter().position(|b| b.capacity() >= needed) {
                pool.swap_remove(index)
            } else {
                pool.pop().unwrap_or_default()
            }
        };
        buf.clear();
        if buf.capacity() < needed {
            buf.reserve(needed);
        }
        buf
    }

    fn put(&self, mut buf: Vec<u8>) {
        if buf.capacity() == 0 || self.closed.load(Ordering::Acquire) {
            return;
        }
        buf.clear();
        let mut pool = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
        if !self.closed.load(Ordering::Acquire) && pool.len() < FRAME_POOL_LIMIT {
            pool.push(buf);
        }
    }

    fn drain(&self) {
        let dropped = {
            let mut pool = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *pool)
        };
        drop(dropped);
    }

    fn clear(&self) {
        let dropped = {
            let mut pool = self.buffers.lock().unwrap_or_else(|e| e.into_inner());
            self.closed.store(true, Ordering::Release);
            std::mem::take(&mut *pool)
        };
        drop(dropped);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.buffers.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// RAII owner of a Win32 NT kernel handle (exported shared DXGI/D3D11 resource/fence or event handle).
struct OwnedWinHandle(HANDLE);

// SAFETY: Win32 kernel handles are process-global identifiers valid on any thread until closed once.
unsafe impl Send for OwnedWinHandle {}
unsafe impl Sync for OwnedWinHandle {}

impl OwnedWinHandle {
    fn new(handle: HANDLE) -> Option<Self> {
        if handle.is_invalid() || handle.0.is_null() {
            return None;
        }
        Some(Self(handle))
    }

    fn create_event(manual_reset: bool) -> Option<Self> {
        // SAFETY: creates an unnamed private Win32 event handle.
        let handle = unsafe { CreateEventW(None, manual_reset, false, PCWSTR::null()) }.ok()?;
        Self::new(handle)
    }

    #[inline]
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedWinHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: sole owner of this Win32 handle.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Pure 2-slot double-buffered staging ring state machine used for non-blocking `DO_NOT_WAIT` readbacks.
#[derive(Clone, Debug, Default)]
struct StagingRingState {
    pending: [bool; 2],
    order: VecDeque<usize>,
}

impl StagingRingState {
    /// Returns an idle slot index eligible for a new GPU `CopyResource`, or `None` when both slots are still pending.
    fn free_slot(&self) -> Option<usize> {
        self.pending.iter().position(|&busy| !busy)
    }

    /// Marks `slot` as having an in-flight GPU copy queued into it (FIFO order).
    fn mark_queued(&mut self, slot: usize) {
        debug_assert!(slot < 2 && !self.pending[slot]);
        self.pending[slot] = true;
        self.order.push_back(slot);
    }

    /// Returns the oldest pending slot eligible for non-blocking `Map(DO_NOT_WAIT)`.
    ///
    /// Waits until both slots are queued (`order.len() >= 2`) so a slot is never mapped on the same frame it was
    /// just submitted (1-frame pipeline delay, avoiding immediate `DXGI_ERROR_WAS_STILL_DRAWING` stalls).
    fn ready_candidate(&self) -> Option<usize> {
        (self.order.len() >= 2)
            .then(|| self.order.front().copied())
            .flatten()
    }

    /// Releases `slot` after `Unmap` (or on fatal map error).
    fn mark_consumed(&mut self, slot: usize) {
        if slot < 2 {
            self.pending[slot] = false;
        }
        if let Some(pos) = self.order.iter().position(|&entry| entry == slot) {
            self.order.remove(pos);
        }
    }

    /// Drops any pending-slot bookkeeping (e.g. on dimension change or stale preview expiry).
    fn reset(&mut self) {
        self.pending = [false; 2];
        self.order.clear();
    }
}

/// Bounded FIFO queue used by [`WgcCloseQueue`] to track submitted WGC frames awaiting GPU read completion.
#[derive(Debug)]
struct PendingCloseQueue<T> {
    items: VecDeque<T>,
    max_len: usize,
}

impl<T> PendingCloseQueue<T> {
    fn new(max_len: usize) -> Self {
        let cap = max_len.max(1);
        Self {
            items: VecDeque::with_capacity(cap),
            max_len: cap,
        }
    }

    /// Enqueues `item`, returning the evicted oldest item if the queue was already at capacity.
    fn push_bounded(&mut self, item: T) -> Option<T> {
        let evicted = if self.items.len() >= self.max_len {
            self.items.pop_front()
        } else {
            None
        };
        self.items.push_back(item);
        evicted
    }

    fn pop_front(&mut self) -> Option<T> {
        self.items.pop_front()
    }

    fn drain_all(&mut self) -> Vec<T> {
        self.items.drain(..).collect()
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.items.len()
    }
}

enum CloseWait {
    /// Preferred WDDM 2.x path: event-driven `ID3D11Fence::SetEventOnCompletion` + `WaitForMultipleObjects`.
    Fence { fence: ID3D11Fence, value: u64 },
    /// Fallback when `ID3D11Device5` / `ID3D11Fence` is unavailable: 1 ms non-flushing `D3D11_QUERY_EVENT` poll.
    Query {
        context: ID3D11DeviceContext,
        query: ID3D11Query,
    },
    /// Close without waiting (fence/query creation unavailable).
    Immediate,
}

struct PendingClose {
    frame: ClosingFrame,
    wait: CloseWait,
}

// SAFETY: `Direct3D11CaptureFrame` from `CreateFreeThreaded` is agile/free-threaded, and the D3D11 fence/query/context
// objects belong to a multithread-protected free-threaded D3D11 device.
unsafe impl Send for PendingClose {}

struct CloseQueueInner {
    pending: PendingCloseQueue<PendingClose>,
    in_flight: bool,
    shutdown: bool,
}

/// Dedicated background worker (`dc-media-wgc-close`) that calls `Direct3D11CaptureFrame::Close()` as soon as the
/// capture GPU signals it finished reading each WGC frame. Returning pool buffers via an event wait keeps DWM from
/// stalling on in-flight GPU reads and releases buffers within <1 ms even during static screens or cursor-only motion.
struct WgcCloseQueue {
    state: Arc<(Mutex<CloseQueueInner>, Condvar, Condvar)>,
    cancel_flag: Arc<AtomicBool>,
    cancel_event: Option<Arc<OwnedWinHandle>>,
    thread: Option<JoinHandle<()>>,
}

impl WgcCloseQueue {
    fn start(max_pending: usize) -> Self {
        let state = Arc::new((
            Mutex::new(CloseQueueInner {
                pending: PendingCloseQueue::new(max_pending),
                in_flight: false,
                shutdown: false,
            }),
            Condvar::new(),
            Condvar::new(),
        ));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_event = OwnedWinHandle::create_event(true).map(Arc::new);
        let worker_state = Arc::clone(&state);
        let worker_cancel = Arc::clone(&cancel_flag);
        let worker_cancel_event = cancel_event.clone();
        let thread = std::thread::Builder::new()
            .name("dc-media-wgc-close".into())
            .spawn(move || {
                let _unthrottled = crate::throttle::Guard::acquire();
                let fence_event = OwnedWinHandle::create_event(false);
                let waiter = crate::throttle::Waiter::new();
                let (lock, item_cv, drained_cv) = &*worker_state;
                loop {
                    let mut entry = {
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(next) = guard.pending.pop_front() {
                                guard.in_flight = true;
                                break next;
                            }
                            if guard.shutdown {
                                drained_cv.notify_all();
                                return;
                            }
                            guard = item_cv.wait(guard).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    if !worker_cancel.load(Ordering::Acquire) {
                        wait_for_close(
                            &entry.wait,
                            fence_event.as_ref(),
                            worker_cancel_event.as_deref(),
                            &worker_cancel,
                            &waiter,
                        );
                    }
                    entry.frame.close_now();
                    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    guard.in_flight = false;
                    if guard.pending.is_empty() {
                        drained_cv.notify_all();
                    }
                }
            })
            .ok();
        Self {
            state,
            cancel_flag,
            cancel_event,
            thread,
        }
    }

    fn enqueue(&self, mut frame: ClosingFrame, wait: CloseWait) {
        if self.thread.is_none() || matches!(wait, CloseWait::Immediate) {
            frame.close_now();
            return;
        }
        let (lock, item_cv, _) = &*self.state;
        let evicted = {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            if guard.shutdown {
                drop(guard);
                frame.close_now();
                return;
            }
            let evicted = guard.pending.push_bounded(PendingClose { frame, wait });
            item_cv.notify_one();
            evicted
        };
        if let Some(mut old) = evicted {
            old.frame.close_now();
        }
    }

    /// Waits up to `timeout` for all queued WGC frames to finish GPU reading and close; force-closes any stragglers
    /// on timeout so `pool.Recreate` or shutdown never deadlocks on a stalled/removed device.
    fn flush_sync(&self, timeout: Duration) {
        let (lock, _, drained_cv) = &*self.state;
        let deadline = Instant::now() + timeout;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !guard.pending.is_empty() || guard.in_flight {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next, res) = drained_cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
            if res.timed_out() {
                break;
            }
        }
        if guard.pending.is_empty() && !guard.in_flight {
            return;
        }
        let leftover = guard.pending.drain_all();
        self.cancel_flag.store(true, Ordering::Release);
        if let Some(ev) = &self.cancel_event {
            // SAFETY: signaling private manual-reset Win32 event owned by `self`.
            unsafe {
                let _ = SetEvent(ev.raw());
            }
        }
        drop(guard);
        for mut entry in leftover {
            entry.frame.close_now();
        }
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let cancel_deadline = Instant::now() + Duration::from_millis(100);
        while guard.in_flight {
            let remaining = cancel_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next, _) = drained_cv
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
        if !guard.shutdown {
            if let Some(ev) = &self.cancel_event {
                // SAFETY: resetting private manual-reset Win32 event once cancelled drain finishes.
                unsafe {
                    let _ = ResetEvent(ev.raw());
                }
            }
            self.cancel_flag.store(false, Ordering::Release);
        }
    }
}

impl Drop for WgcCloseQueue {
    fn drop(&mut self) {
        self.flush_sync(CLOSE_FLUSH_TIMEOUT);
        let (lock, item_cv, _) = &*self.state;
        let leftover = {
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown = true;
            let leftover = guard.pending.drain_all();
            item_cv.notify_all();
            leftover
        };
        self.cancel_flag.store(true, Ordering::Release);
        if let Some(ev) = &self.cancel_event {
            // SAFETY: wake worker thread if still inside `WaitForMultipleObjects`.
            unsafe {
                let _ = SetEvent(ev.raw());
            }
        }
        for mut entry in leftover {
            entry.frame.close_now();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn wait_for_close(
    wait: &CloseWait,
    fence_event: Option<&OwnedWinHandle>,
    cancel_event: Option<&OwnedWinHandle>,
    cancel_flag: &AtomicBool,
    waiter: &crate::throttle::Waiter,
) {
    match wait {
        CloseWait::Immediate => {}
        CloseWait::Fence { fence, value } => {
            // SAFETY: `GetCompletedValue` is lock-free and thread-safe on a free-threaded D3D11 fence.
            let done = unsafe { fence.GetCompletedValue() };
            if done >= *value || done == u64::MAX {
                return;
            }
            if let Some(ev) = fence_event {
                // SAFETY: `ev` is an auto-reset Win32 event alive for the duration of the wait.
                if unsafe { fence.SetEventOnCompletion(*value, ev.raw()) }.is_ok() {
                    if let Some(cancel_ev) = cancel_event {
                        let handles = [ev.raw(), cancel_ev.raw()];
                        // SAFETY: both handles stay valid across the wait.
                        unsafe {
                            let _ = WaitForMultipleObjects(&handles, false, CLOSE_WAIT_TIMEOUT_MS);
                        }
                    } else {
                        let handles = [ev.raw()];
                        // SAFETY: `ev` stays valid across the wait.
                        unsafe {
                            let _ = WaitForMultipleObjects(&handles, false, CLOSE_WAIT_TIMEOUT_MS);
                        }
                    }
                    return;
                }
            }
            let deadline = Instant::now() + Duration::from_millis(u64::from(CLOSE_WAIT_TIMEOUT_MS));
            while !cancel_flag.load(Ordering::Acquire) && Instant::now() < deadline {
                // SAFETY: lock-free fence value poll when `CreateEventW`/`SetEventOnCompletion` failed.
                let cur = unsafe { fence.GetCompletedValue() };
                if cur >= *value || cur == u64::MAX {
                    return;
                }
                waiter.sleep(Duration::from_millis(1));
            }
        }
        CloseWait::Query { context, query } => {
            let deadline = Instant::now() + Duration::from_millis(u64::from(CLOSE_WAIT_TIMEOUT_MS));
            while !cancel_flag.load(Ordering::Acquire) && Instant::now() < deadline {
                // SAFETY: `context` has `SetMultithreadProtected(true)` enabled; `DONOTFLUSH` never submits work.
                if unsafe { poll_event_query(context, query) } {
                    return;
                }
                waiter.sleep(Duration::from_millis(1));
            }
        }
    }
}

/// Non-blocking poll of a `D3D11_QUERY_EVENT` query.
///
/// Invokes the raw vtable method because `windows` 0.62's `ID3D11DeviceContext::GetData` converts `HRESULT` with
/// `.ok()`, which conflates `S_FALSE` (still running) with `S_OK` (completed).
unsafe fn poll_event_query(context: &ID3D11DeviceContext, query: &ID3D11Query) -> bool {
    let mut done: u32 = 0;
    // SAFETY: `ID3D11Query` inherits directly from `ID3D11Asynchronous`; `done` is a valid 4-byte out buffer for
    // `D3D11_QUERY_EVENT` (`BOOL`).
    let hr = unsafe {
        (Interface::vtable(context).GetData)(
            context.as_raw(),
            query.as_raw(),
            (&raw mut done).cast(),
            size_of::<u32>() as u32,
            D3D11_ASYNC_GETDATA_DONOTFLUSH.0 as u32,
        )
    };
    (hr == S_OK && done != 0) || hr.is_err()
}

enum CaptureCloseSync {
    Fence {
        context4: ID3D11DeviceContext4,
        fence: ID3D11Fence,
        next_value: u64,
    },
    Query,
}

impl CaptureCloseSync {
    fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Self {
        if let (Ok(dev5), Ok(ctx4)) = (
            device.cast::<ID3D11Device5>(),
            context.cast::<ID3D11DeviceContext4>(),
        ) {
            let mut fence: Option<ID3D11Fence> = None;
            // SAFETY: creates a local (non-shared) D3D11 fence on the live capture device.
            if unsafe { dev5.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence) }.is_ok()
                && let Some(fence) = fence
            {
                return Self::Fence {
                    context4: ctx4,
                    fence,
                    next_value: 0,
                };
            }
        }
        Self::Query
    }

    /// Queues a GPU completion marker on `context` (caller must call `context.Flush()` right afterward).
    unsafe fn signal(&mut self, device: &ID3D11Device, context: &ID3D11DeviceContext) -> CloseWait {
        match self {
            Self::Fence {
                context4,
                fence,
                next_value,
            } => {
                *next_value = next_value.saturating_add(1);
                let value = *next_value;
                // SAFETY: called under `reader` lock right after GPU commands on the capture context.
                if unsafe { context4.Signal(&*fence, value) }.is_ok() {
                    CloseWait::Fence {
                        fence: fence.clone(),
                        value,
                    }
                } else {
                    CloseWait::Immediate
                }
            }
            Self::Query => {
                let desc = D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                };
                let mut query: Option<ID3D11Query> = None;
                // SAFETY: creates a lightweight event query on the live capture device.
                if unsafe { device.CreateQuery(&desc, Some(&mut query)) }.is_ok()
                    && let Some(query) = query
                {
                    // SAFETY: ends the event query right after the GPU blit under `reader` lock.
                    unsafe {
                        context.End(&query);
                    }
                    CloseWait::Query {
                        context: context.clone(),
                        query,
                    }
                } else {
                    CloseWait::Immediate
                }
            }
        }
    }
}

/// Capture-side handles for cross-device shared NT NV12 slots synchronized by dual shared `ID3D11Fence`s.
struct CaptureShareSync {
    encode_device1: ID3D11Device1,
    capture_context4: ID3D11DeviceContext4,
    ready_fence: ID3D11Fence,
    release_fence: ID3D11Fence,
    // A signal belongs to the fence, which can outlive the converter.
    next_ready: Arc<AtomicU64>,
}

/// Local same-device GPU completion sync when a dedicated encode device is unavailable.
enum SameDeviceSlotSync {
    Fence {
        context4: ID3D11DeviceContext4,
        fence: ID3D11Fence,
        next_value: u64,
    },
    Query,
}

impl SameDeviceSlotSync {
    fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Self {
        if let (Ok(dev5), Ok(ctx4)) = (
            device.cast::<ID3D11Device5>(),
            context.cast::<ID3D11DeviceContext4>(),
        ) {
            let mut fence: Option<ID3D11Fence> = None;
            // SAFETY: local non-shared fence for gating NV12 slot reuse in same-device fallback mode.
            if unsafe { dev5.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence) }.is_ok()
                && let Some(fence) = fence
            {
                return Self::Fence {
                    context4: ctx4,
                    fence,
                    next_value: 0,
                };
            }
        }
        Self::Query
    }

    unsafe fn mark_submitted(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        slot: &Nv12Slot,
    ) {
        match self {
            Self::Fence {
                context4,
                fence,
                next_value,
            } => {
                *next_value = next_value.saturating_add(1);
                let value = *next_value;
                // SAFETY: called under `reader` lock immediately after encoder submission.
                if unsafe { context4.Signal(&*fence, value) }.is_ok() {
                    unsafe {
                        context.Flush();
                    }
                    slot.release_value.store(value, Ordering::Release);
                }
            }
            Self::Query => {
                let desc = D3D11_QUERY_DESC {
                    Query: D3D11_QUERY_EVENT,
                    MiscFlags: 0,
                };
                let mut query: Option<ID3D11Query> = None;
                // SAFETY: creates an event query on the live capture device.
                if unsafe { device.CreateQuery(&desc, Some(&mut query)) }.is_ok()
                    && let Some(query) = query
                {
                    // SAFETY: ends the event query and flushes so non-blocking polls advance.
                    unsafe {
                        context.End(&query);
                        context.Flush();
                    }
                    *slot.done_query.lock().unwrap_or_else(|e| e.into_inner()) = Some(query);
                }
            }
        }
    }

    fn is_slot_complete(&self, context: &ID3D11DeviceContext, slot: &Nv12Slot) -> bool {
        match self {
            Self::Fence { fence, .. } => {
                let target = slot.release_value.load(Ordering::Acquire);
                if target == 0 {
                    return true;
                }
                // SAFETY: lock-free fence query on a live D3D11 fence.
                let done = unsafe { fence.GetCompletedValue() };
                done >= target || done == u64::MAX
            }
            Self::Query => {
                let mut guard = slot.done_query.lock().unwrap_or_else(|e| e.into_inner());
                let Some(query) = guard.as_ref() else {
                    return true;
                };
                // SAFETY: `DONOTFLUSH` non-blocking completion check under `reader` lock.
                if unsafe { poll_event_query(context, query) } {
                    *guard = None;
                    true
                } else {
                    false
                }
            }
        }
    }
}

/// Encode-device-private `DXGI_FORMAT_NV12` texture slot handed directly to Media Foundation after the cross-device
/// `ready_fence` wait and intra-VRAM `CopyResource` complete on `encode_context`.
struct EncodeLocalSlot {
    texture: ID3D11Texture2D,
    idle_refcount: u32,
    done_value: u64,
}

/// Dedicated hardware encode `ID3D11Device` paired with the WGC capture device on the same adapter LUID via dual
/// shared `ID3D11Fence`s (`ready` capture->encode, `release` encode->capture).
///
/// Field order keeps opened fences, shared NT handles, and encode-local slots releasing before `encode_context` and
/// `encode_device`.
struct EncodeBridge {
    local_pool: Vec<EncodeLocalSlot>,
    local_size: (u32, u32),
    last_local_idx: Option<usize>,
    pending_releases: Vec<Weak<Nv12Slot>>,
    ready_fence: ID3D11Fence,
    release_fence: ID3D11Fence,
    capture_ready_fence: ID3D11Fence,
    capture_release_fence: ID3D11Fence,
    _ready_handle: OwnedWinHandle,
    _release_handle: OwnedWinHandle,
    encode_device1: ID3D11Device1,
    encode_context4: ID3D11DeviceContext4,
    encode_context: ID3D11DeviceContext,
    encode_device: ID3D11Device,
    next_ready: Arc<AtomicU64>,
    next_release: u64,
}

impl EncodeBridge {
    /// Attempts to open a separate hardware encode `ID3D11Device` matching `adapter_luid` and verifies shared NT
    /// `DXGI_FORMAT_NV12` texture + dual `ID3D11Fence` sharing before returning `Some`.
    fn try_create(
        capture_device: &ID3D11Device,
        capture_context: &ID3D11DeviceContext,
        adapter_luid: Option<u64>,
    ) -> Option<Self> {
        let cap_dev5: ID3D11Device5 = match capture_device.cast() {
            Ok(dev) => dev,
            Err(err) => {
                tracing::debug!(
                    "separate encode device skipped (capture ID3D11Device5 unavailable): {err}"
                );
                return None;
            }
        };
        if let Err(err) = capture_context.cast::<ID3D11DeviceContext4>() {
            tracing::debug!(
                "separate encode device skipped (capture ID3D11DeviceContext4 unavailable): {err}"
            );
            return None;
        }
        let (encode_device, encode_context) = create_encode_device(adapter_luid)?;
        let encode_device1: ID3D11Device1 = encode_device.cast().ok()?;
        let encode_device5: ID3D11Device5 = encode_device.cast().ok()?;
        let encode_context4: ID3D11DeviceContext4 = encode_context.cast().ok()?;
        // SAFETY: both devices are live multithread-protected hardware D3D11 devices on the same adapter LUID;
        // every exported NT handle is wrapped immediately in RAII `OwnedWinHandle`.
        unsafe {
            let mut cap_ready: Option<ID3D11Fence> = None;
            if let Err(err) = cap_dev5.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut cap_ready) {
                tracing::debug!(
                    "separate encode device skipped (shared ready fence failed): {err}"
                );
                return None;
            }
            let capture_ready_fence = cap_ready?;
            let ready_raw = capture_ready_fence
                .CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())
                .ok()?;
            let ready_handle = OwnedWinHandle::new(ready_raw)?;

            let mut cap_release: Option<ID3D11Fence> = None;
            if let Err(err) = cap_dev5.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut cap_release) {
                tracing::debug!(
                    "separate encode device skipped (shared release fence failed): {err}"
                );
                return None;
            }
            let capture_release_fence = cap_release?;
            let release_raw = capture_release_fence
                .CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())
                .ok()?;
            let release_handle = OwnedWinHandle::new(release_raw)?;

            let mut enc_ready: Option<ID3D11Fence> = None;
            if let Err(err) = encode_device5.OpenSharedFence(ready_handle.raw(), &mut enc_ready) {
                tracing::debug!(
                    "separate encode device skipped (OpenSharedFence ready failed): {err}"
                );
                return None;
            }
            let ready_fence = enc_ready?;

            let mut enc_release: Option<ID3D11Fence> = None;
            if let Err(err) = encode_device5.OpenSharedFence(release_handle.raw(), &mut enc_release)
            {
                tracing::debug!(
                    "separate encode device skipped (OpenSharedFence release failed): {err}"
                );
                return None;
            }
            let release_fence = enc_release?;

            // Probe a tiny 16x16 shared NT NV12 surface before binding `IMFDXGIDeviceManager` to `encode_device`.
            if let Err(err) = create_shared_nv12_pair(capture_device, &encode_device1, 16, 16) {
                tracing::debug!(
                    "separate encode device skipped (shared NT NV12 probe failed): {err}"
                );
                return None;
            }

            Some(Self {
                local_pool: Vec::with_capacity(MAX_NV12_SLOTS),
                local_size: (0, 0),
                last_local_idx: None,
                pending_releases: Vec::with_capacity(MAX_NV12_SLOTS),
                ready_fence,
                release_fence,
                capture_ready_fence,
                capture_release_fence,
                _ready_handle: ready_handle,
                _release_handle: release_handle,
                encode_device1,
                encode_context4,
                encode_context,
                encode_device,
                next_ready: Arc::new(AtomicU64::new(0)),
                next_release: 0,
            })
        }
    }

    fn capture_sync(&self, capture_context: &ID3D11DeviceContext) -> Option<CaptureShareSync> {
        Some(CaptureShareSync {
            encode_device1: self.encode_device1.clone(),
            capture_context4: capture_context.cast().ok()?,
            ready_fence: self.capture_ready_fence.clone(),
            release_fence: self.capture_release_fence.clone(),
            next_ready: Arc::clone(&self.next_ready),
        })
    }

    fn acquire_local_slot(&mut self, width: u32, height: u32) -> Option<usize> {
        if self.local_size != (width, height) {
            self.local_pool.clear();
            self.local_size = (width, height);
            self.last_local_idx = None;
        }
        // SAFETY: lock-free completion check on `release_fence`.
        let completed = unsafe { self.release_fence.GetCompletedValue() };
        for (idx, slot) in self.local_pool.iter().enumerate() {
            // SAFETY: queries public COM refcount on encode-device-local NV12 texture.
            let idle_ref = unsafe { com_refcount(&slot.texture) } <= slot.idle_refcount;
            let gpu_done =
                slot.done_value == 0 || completed == u64::MAX || completed >= slot.done_value;
            if idle_ref && gpu_done {
                return Some(idx);
            }
        }
        if self.local_pool.len() < MAX_NV12_SLOTS {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut tex = None;
            // SAFETY: creates a non-shared NV12 texture local to `encode_device` for WDDM intra-device NVENC sync.
            unsafe {
                self.encode_device
                    .CreateTexture2D(&desc, None, Some(&mut tex))
                    .ok()?;
                let texture = tex?;
                let idle_refcount = com_refcount(&texture);
                self.local_pool.push(EncodeLocalSlot {
                    texture,
                    idle_refcount,
                    done_value: 0,
                });
            }
            return Some(self.local_pool.len() - 1);
        }
        None
    }

    /// Waits on `ready_fence` on `encode_context`, copies the shared cross-device NT NV12 surface into an
    /// encode-device-local NV12 slot, signals `release_fence` + `Flush()`, and returns the local texture for
    /// `ProcessInput`.
    ///
    /// Hardware video encoders (such as `nvEncMFTH264`) execute on a separate Video Encode engine and do not observe
    /// an unattached `ID3D11DeviceContext4::Wait` on a shared texture that has no pending writes on `encode_device`.
    /// Performing the ~6 us intra-VRAM `CopyResource` between `Wait(ready)` and `Signal(release)` ensures:
    /// 1. `CopyResource` strictly waits on capture's `ready_fence` (zero CPU blocking).
    /// 2. WDDM intra-device hazard tracking strictly orders NVENC reads behind `CopyResource`.
    /// 3. The shared capture slot is released right after `CopyResource` instead of being pinned by async NVENC.
    fn stage_for_encode(&mut self, gpu: &GpuFrame) -> ID3D11Texture2D {
        let ready_value = gpu.ready_value();
        self.last_local_idx = None;
        if let Some(local_idx) = self.acquire_local_slot(gpu.out_width, gpu.out_height) {
            self.next_release = self.next_release.saturating_add(1);
            let rel = self.next_release;
            let local_tex = self.local_pool[local_idx].texture.clone();
            // SAFETY: `ready_fence`, `release_fence`, `gpu.encode_texture()`, and `local_tex` all belong to
            // `encode_device`; capture already called `Flush()` after signaling `ready_value`.
            unsafe {
                if ready_value > 0 {
                    let _ = self.encode_context4.Wait(&self.ready_fence, ready_value);
                }
                self.encode_context
                    .CopyResource(&local_tex, gpu.encode_texture());
                let _ = self.encode_context4.Signal(&self.release_fence, rel);
                self.encode_context.Flush();
            }
            gpu.slot.release_value.store(rel, Ordering::Release);
            gpu.slot.release_pending.store(false, Ordering::Release);
            self.local_pool[local_idx].done_value = rel;
            self.last_local_idx = Some(local_idx);
            return local_tex;
        }
        if ready_value > 0 {
            // SAFETY: fallback when all `MAX_NV12_SLOTS` local textures are still held by the async encoder.
            unsafe {
                let _ = self.encode_context4.Wait(&self.ready_fence, ready_value);
                self.encode_context.Flush();
            }
        }
        gpu.encode_texture().clone()
    }

    fn mark_encoded(&mut self, slot: &Arc<Nv12Slot>) {
        if let Some(local_idx) = self.last_local_idx.take() {
            if let Some(local) = self.local_pool.get_mut(local_idx) {
                self.next_release = self.next_release.saturating_add(1);
                let value = self.next_release;
                // SAFETY: signals `release_fence` on `encode_context` after `ProcessInput` so `local` is gated on
                // both COM refcount return and GPU completion before reuse.
                unsafe {
                    let _ = self.encode_context4.Signal(&self.release_fence, value);
                    self.encode_context.Flush();
                }
                local.done_value = value;
            }
            self.poll_releases();
            return;
        }
        self.next_release = self.next_release.saturating_add(1);
        let value = self.next_release;
        // SAFETY: signals `release_fence` on `encode_context` and flushes so the capture device observes completion.
        unsafe {
            let _ = self.encode_context4.Signal(&self.release_fence, value);
            self.encode_context.Flush();
        }
        slot.release_value.store(value, Ordering::Release);
        let still_held = slot.encode_texture.as_ref().is_some_and(|tex| {
            // SAFETY: queries public COM refcount on `encode_texture`.
            unsafe { com_refcount(tex) > slot.encode_idle_refcount }
        });
        if still_held {
            slot.release_pending.store(true, Ordering::Release);
            let already_tracked = self.pending_releases.iter().any(|weak| {
                weak.upgrade()
                    .is_some_and(|existing| Arc::ptr_eq(&existing, slot))
            });
            if !already_tracked {
                self.pending_releases.push(Arc::downgrade(slot));
            }
        } else {
            slot.release_pending.store(false, Ordering::Release);
        }
        self.poll_releases();
    }

    /// Re-signals `release_fence` for any async-MFT slot whose `encode_texture` COM refcount has now returned to idle.
    fn poll_releases(&mut self) {
        if self.pending_releases.is_empty() {
            return;
        }
        let mut newly_idle: Vec<Arc<Nv12Slot>> = Vec::new();
        self.pending_releases.retain(|weak| {
            let Some(slot) = weak.upgrade() else {
                return false;
            };
            let held = slot.encode_texture.as_ref().is_some_and(|tex| {
                // SAFETY: queries public COM refcount on `encode_texture`.
                unsafe { com_refcount(tex) > slot.encode_idle_refcount }
            });
            if held {
                true
            } else {
                newly_idle.push(slot);
                false
            }
        });
        if newly_idle.is_empty() {
            return;
        }
        self.next_release = self.next_release.saturating_add(1);
        let value = self.next_release;
        // SAFETY: ordered after the async encoder released all textures in `newly_idle`.
        unsafe {
            let _ = self.encode_context4.Signal(&self.release_fence, value);
            self.encode_context.Flush();
        }
        for slot in newly_idle {
            slot.release_value.store(value, Ordering::Release);
            slot.release_pending.store(false, Ordering::Release);
        }
    }

    fn trim(&mut self) {
        self.pending_releases.clear();
        self.local_pool.clear();
        self.local_size = (0, 0);
        self.last_local_idx = None;
        // SAFETY: called during `Capture::drop` after `encoder` and `dxgi_manager` have already dropped.
        unsafe {
            self.encode_context.ClearState();
            self.encode_context.Flush();
            if let Ok(dxgi) = self.encode_device.cast::<IDXGIDevice3>() {
                dxgi.Trim();
            }
        }
    }
}

fn create_encode_device(adapter_luid: Option<u64>) -> Option<(ID3D11Device, ID3D11DeviceContext)> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    let flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    // SAFETY: DXGI adapter lookup and `D3D11CreateDevice` using stack-local out-pointers.
    let res = unsafe {
        if let Some(wanted) = adapter_luid {
            let factory = CreateDXGIFactory1::<IDXGIFactory1>().ok()?;
            let mut chosen = None;
            for index in 0u32.. {
                let Ok(adapter) = factory.EnumAdapters1(index) else {
                    break;
                };
                if let Ok(desc) = adapter.GetDesc1()
                    && pack_luid(desc.AdapterLuid) == wanted
                {
                    chosen = Some(adapter);
                    break;
                }
            }
            let adapter = chosen?;
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        } else {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                flags,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
    };
    if let Err(err) = res {
        tracing::debug!("separate encode D3D11 device creation failed: {err}");
        return None;
    }
    let (device, context) = (device?, context?);
    if let Ok(mt) = context
        .cast::<ID3D11Multithread>()
        .or_else(|_| device.cast::<ID3D11Multithread>())
    {
        // SAFETY: enables D3D11 runtime critical section for the async Media Foundation encoder.
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
    }
    Some((device, context))
}

unsafe fn create_shared_nv12_pair(
    capture_device: &ID3D11Device,
    encode_device1: &ID3D11Device1,
    width: u32,
    height: u32,
) -> windows::core::Result<(ID3D11Texture2D, ID3D11Texture2D, OwnedWinHandle)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
    };
    // SAFETY: creates a fence-synced shared NT NV12 texture on `capture_device` and opens it on `encode_device1`.
    unsafe {
        let mut tex = None;
        capture_device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let capture_tex = tex.ok_or_else(e_fail)?;
        let resource: IDXGIResource1 = capture_tex.cast()?;
        let raw_handle = resource.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null())?;
        let shared_handle = OwnedWinHandle::new(raw_handle).ok_or_else(e_fail)?;
        let encode_tex: ID3D11Texture2D =
            encode_device1.OpenSharedResource1(shared_handle.raw())?;
        Ok((capture_tex, encode_tex, shared_handle))
    }
}

struct Nv12Slot {
    vpov: Option<(u64, ID3D11VideoProcessorOutputView)>,
    y_rtv: Option<ID3D11RenderTargetView>,
    uv_rtv: Option<ID3D11RenderTargetView>,
    /// Capture-device NV12 texture (written by VPE/HLSL, read by local preview / thumbnail staging copies).
    texture: ID3D11Texture2D,
    /// Baseline COM refcount of `texture` when only this slot (and its cached views) hold references.
    idle_refcount: u32,
    /// Opened texture on the dedicated encode `ID3D11Device` (`None` in same-device fallback mode).
    encode_texture: Option<ID3D11Texture2D>,
    /// Baseline COM refcount of `encode_texture` when idle.
    encode_idle_refcount: u32,
    /// Exported NT handle kept alive for the lifetime of the cross-device texture pair.
    _shared_handle: Option<OwnedWinHandle>,
    /// `ready_fence` value signaled on capture after writing this slot (`0` if unsynced / same-device).
    ready_value: AtomicU64,
    /// `release_fence` value signaled after encoder submission / release (`0` if never submitted).
    release_value: AtomicU64,
    /// `true` while the async encoder still held a COM ref to `encode_texture` after `ProcessInput`.
    release_pending: AtomicBool,
    /// Optional non-blocking `D3D11_QUERY_EVENT` fallback when `ID3D11Fence` is unavailable.
    done_query: Mutex<Option<ID3D11Query>>,
}

// SAFETY: `ID3D11Texture2D` and its views belong to multithread-protected D3D11 devices; writes only occur when
// `Arc::strong_count == 1` under the `Reader` mutex after both COM refcounts and GPU fences/queries report idle.
unsafe impl Send for Nv12Slot {}
unsafe impl Sync for Nv12Slot {}

/// Monotonic identifier assigned to every [`Capture`] instance so a stale [`GpuFrame`] from a torn-down D3D11
/// device can never be passed to a replacement capture or encoder.
fn next_capture_id() -> u64 {
    static NEXT_CAPTURE_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_CAPTURE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Returns `true` only when a [`GpuFrame`] tagged with `gpu_capture_id` belongs to the active capture `capture_id`.
pub(crate) fn gpu_frame_belongs_to_capture(gpu_capture_id: u64, capture_id: u64) -> bool {
    gpu_capture_id == capture_id
}

/// Lease on one pooled GPU-resident `DXGI_FORMAT_NV12` texture slot.
pub(crate) struct GpuFrame {
    pub capture_id: u64,
    slot: Arc<Nv12Slot>,
    pub out_width: u32,
    pub out_height: u32,
    /// Letterboxed content rectangle `(x, y, width, height)` inside `(out_width, out_height)`.
    pub content_rect: (u32, u32, u32, u32),
}

impl GpuFrame {
    /// Capture-device NV12 texture (for local preview / VPE thumbnail copies or same-device encode).
    pub(crate) fn texture(&self) -> &ID3D11Texture2D {
        &self.slot.texture
    }

    /// Encode-device NV12 texture (cross-device opened texture when separate encode device is active, otherwise
    /// `self.texture()`).
    pub(crate) fn encode_texture(&self) -> &ID3D11Texture2D {
        self.slot
            .encode_texture
            .as_ref()
            .unwrap_or(&self.slot.texture)
    }

    /// Capture-device `ready_fence` value that the encode device must wait on before reading `encode_texture()`.
    pub(crate) fn ready_value(&self) -> u64 {
        self.slot.ready_value.load(Ordering::Acquire)
    }
}

/// A captured picture: either tightly packed CPU BGRA (`data`, `gpu: None`) or a zero-copy GPU NV12 texture lease
/// (`gpu: Some`, `data` empty with zero host allocation).
pub(crate) struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    /// When the system handed the picture over, before the read-back: its RTP timestamp, so the encode time does not
    /// jitter the viewers' playout.
    pub at: Instant,
    /// Whether this frame was captured from an HDR scRGB pool and tonemapped to SDR BGRA.
    pub hdr: bool,
    pub gpu: Option<GpuFrame>,
    pool: Option<Arc<BufferPool>>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        let data = std::mem::take(&mut self.data);
        if let Some(pool) = self.pool.take() {
            pool.put(data);
        }
    }
}

/// `E_ACCESSDENIED`; Windows 11's "Screenshots and screen recording" privacy setting returns it.
const ACCESS_DENIED: u32 = 0x8007_0005;
/// How often a pending consent wait checks whether the share was cancelled.
const CONSENT_POLL: Duration = Duration::from_millis(50);
/// A consent prompt nobody answers must not hold a share forever.
const CONSENT_TIMEOUT: Duration = Duration::from_secs(20);

/// Moves a value to another thread when the caller guarantees it is used under a lock, one thread at a time.
struct Locked<T>(T);
// SAFETY: every use goes through the Mutex that owns it, so the value is touched by one thread at a time, and D3D11
// devices created without the single-threaded flag are free-threaded.
unsafe impl<T> Send for Locked<T> {}

/// The part of a captured texture a share sends, in texture pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A window's client area inside its capture, from screen rectangles: the capture covers the window's extended frame
/// bounds (`frame`, left/top/right/bottom), the client area starts at `client_origin` on screen and is `client_size`
/// big. The part of the client area inside the `content` WGC delivered, cut to even sides, so a share at the source's
/// size encodes the client area pixel for pixel (a borderless window's client area can reach a pixel past its frame).
/// `None` when there is no usable client area (a minimized window): the whole frame.
pub(crate) fn client_crop(
    frame: (i32, i32, i32, i32),
    client_origin: (i32, i32),
    client_size: (u32, u32),
    content: (u32, u32),
) -> Option<Crop> {
    let left = i64::from(client_origin.0) - i64::from(frame.0);
    let top = i64::from(client_origin.1) - i64::from(frame.1);
    let right = (left + i64::from(client_size.0)).min(i64::from(content.0));
    let bottom = (top + i64::from(client_size.1)).min(i64::from(content.1));
    let (x, y) = (left.max(0), top.max(0));
    let width = u32::try_from(right - x).ok()? & !1;
    let height = u32::try_from(bottom - y).ok()? & !1;
    let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
    (width >= 2 && height >= 2).then_some(Crop {
        x,
        y,
        width,
        height,
    })
}

struct Reader {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    d3d: IDirect3DDevice,
    staging: Option<(ID3D11Texture2D, u32, u32, DXGI_FORMAT)>,
    /// Persistent 2-slot NV12 staging ring for non-blocking local preview readbacks.
    nv12_staging: Option<Nv12StagingRing>,
    /// Persistent VPE processor, small BGRA target, and 2-slot BGRA staging ring for uploaded thumbnails.
    preview_vpe: Option<PreviewVpeState>,
    /// Tiny (`64x36` BGRA or `16x16` NV12 grid) non-blocking GPU sampler used only until the first real picture.
    black_sample: Option<BlackSampleState>,
    /// GPU completion marker source for deferring `Direct3D11CaptureFrame::Close()` until reads finish.
    close_sync: CaptureCloseSync,
    /// Event-driven worker thread closing WGC frames right after the GPU finishes reading them.
    close_queue: WgcCloseQueue,
    /// A shared window, cropped to its client area; `None` for a display.
    window: Option<HWND>,
    last_size: SizeInt32,
    pool_format: DirectXPixelFormat,
    sdr_white_scrgb: f32,
    tonemapper: Option<HdrTonemapper>,
    gpu_pipeline: Option<GpuNv12Pipeline>,
    buffers: Arc<BufferPool>,
    stopped: bool,
}

const TONEMAP_HLSL: &[u8] = b"
cbuffer Params : register(b0) {
    uint crop_x;
    uint crop_y;
    float inv_sdr_white;
    float _pad;
};
Texture2D<float4> srcTex : register(t0);

float4 VSMain(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float linear_to_srgb(float v) {
    v = saturate(v);
    return (v <= 0.0031308) ? (v * 12.92) : (1.055 * pow(max(v, 0.0031308), 1.0 / 2.4) - 0.055);
}

float sanitize_scrgb(float v) {
    uint bits = asuint(v);
    if ((bits & 0x7F800000u) == 0x7F800000u) {
        if ((bits & 0x007FFFFFu) != 0u) return 0.0;
        return (bits == 0x7F800000u) ? 125.0 : 0.0;
    }
    return clamp(v, 0.0, 125.0);
}

float4 PSMain(float4 pos : SV_Position) : SV_Target {
    float3 rgb = srcTex.Load(int3(int(pos.x) + int(crop_x), int(pos.y) + int(crop_y), 0)).rgb;
    rgb = float3(sanitize_scrgb(rgb.r), sanitize_scrgb(rgb.g), sanitize_scrgb(rgb.b));
    float3 c = rgb * inv_sdr_white;
    float peak = max(c.r, max(c.g, c.b));
    const float KNEE = 0.85;
    if (peak > KNEE) {
        float excess = peak - KNEE;
        float head = 1.0 - KNEE;
        float new_peak = KNEE + head * (excess / (head + excess));
        c *= (new_peak / peak);
    }
    return float4(linear_to_srgb(c.r), linear_to_srgb(c.g), linear_to_srgb(c.b), 1.0);
}
";

#[repr(C)]
#[derive(Clone, Copy)]
struct TonemapParams {
    crop_x: u32,
    crop_y: u32,
    inv_sdr_white: f32,
    _pad: f32,
}

struct HdrTonemapper {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    rs: ID3D11RasterizerState,
    cb: ID3D11Buffer,
    rt: Option<(ID3D11Texture2D, ID3D11RenderTargetView, u32, u32)>,
}

fn compile_hlsl_source(
    source: &[u8],
    entry: &[u8],
    target: &[u8],
    flags: u32,
) -> windows::core::Result<ID3DBlob> {
    let mut code = None;
    // SAFETY: `source` is valid ASCII HLSL; `entry` and `target` are NUL-terminated.
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry.as_ptr()),
            PCSTR(target.as_ptr()),
            flags,
            0,
            &mut code,
            None,
        )?;
    }
    code.ok_or_else(e_fail)
}

fn compile_hlsl(entry: &[u8], target: &[u8]) -> windows::core::Result<ID3DBlob> {
    // `D3DCOMPILE_IEEE_STRICTNESS` (/Gis) preserves strict IEEE-754 float semantics in the tonemapper.
    compile_hlsl_source(TONEMAP_HLSL, entry, target, D3DCOMPILE_IEEE_STRICTNESS)
}

impl HdrTonemapper {
    fn new(device: &ID3D11Device) -> windows::core::Result<Self> {
        let vs_blob = compile_hlsl(b"VSMain\0", b"vs_5_0\0")?;
        let ps_blob = compile_hlsl(b"PSMain\0", b"ps_5_0\0")?;
        let mut vs = None;
        let mut ps = None;
        // SAFETY: shader blobs come from D3DCompile above and live for the duration of creation.
        unsafe {
            let vs_bytes = std::slice::from_raw_parts(
                vs_blob.GetBufferPointer().cast::<u8>(),
                vs_blob.GetBufferSize(),
            );
            device.CreateVertexShader(vs_bytes, None, Some(&mut vs))?;
            let ps_bytes = std::slice::from_raw_parts(
                ps_blob.GetBufferPointer().cast::<u8>(),
                ps_blob.GetBufferSize(),
            );
            device.CreatePixelShader(ps_bytes, None, Some(&mut ps))?;
        }
        let rs_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            DepthClipEnable: false.into(),
            ..Default::default()
        };
        let mut rs = None;
        unsafe { device.CreateRasterizerState(&rs_desc, Some(&mut rs))? };
        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<TonemapParams>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let mut cb = None;
        unsafe { device.CreateBuffer(&cb_desc, None, Some(&mut cb))? };
        match (vs, ps, rs, cb) {
            (Some(vs), Some(ps), Some(rs), Some(cb)) => Ok(Self {
                vs,
                ps,
                rs,
                cb,
                rt: None,
            }),
            _ => Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x8000_4005_u32 as i32,
            ))),
        }
    }

    /// Runs the HDR scRGB -> sRGB BGRA tonemap pass into the cached GPU render target and returns a handle to it.
    ///
    /// # Safety
    /// Caller guarantees `src_tex` is an `R16G16B16A16_FLOAT` texture at least `crop.x + crop.width` by
    /// `crop.y + crop.height`.
    unsafe fn tonemap_to_rt(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        src_tex: &ID3D11Texture2D,
        crop: Crop,
        sdr_white_scrgb: f32,
    ) -> windows::core::Result<ID3D11Texture2D> {
        if self
            .rt
            .as_ref()
            .is_none_or(|(_, _, w, h)| *w != crop.width || *h != crop.height)
        {
            let rt_desc = D3D11_TEXTURE2D_DESC {
                Width: crop.width,
                Height: crop.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut rt_tex = None;
            unsafe { device.CreateTexture2D(&rt_desc, None, Some(&mut rt_tex))? };
            let rt_tex = rt_tex.ok_or_else(e_fail)?;
            let mut rtv = None;
            unsafe { device.CreateRenderTargetView(&rt_tex, None, Some(&mut rtv))? };
            let rtv = rtv.ok_or_else(e_fail)?;
            self.rt = Some((rt_tex, rtv, crop.width, crop.height));
        }
        let Some((rt_tex, rtv, _, _)) = self.rt.as_ref() else {
            return Err(e_fail());
        };
        let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                },
            },
        };
        let mut srv = None;
        unsafe { device.CreateShaderResourceView(src_tex, Some(&srv_desc), Some(&mut srv))? };
        let params = TonemapParams {
            crop_x: crop.x,
            crop_y: crop.y,
            inv_sdr_white: 1.0 / sdr_white_scrgb.max(0.5),
            _pad: 0.0,
        };
        let vp = D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: crop.width as f32,
            Height: crop.height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        unsafe {
            context.UpdateSubresource(&self.cb, 0, None, (&raw const params).cast(), 0, 0);
            context.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
            context.RSSetViewports(Some(&[vp]));
            context.RSSetState(&self.rs);
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vs, None);
            context.PSSetShader(&self.ps, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            context.PSSetShaderResources(0, Some(&[srv]));
            context.Draw(3, 0);
            // Unbind SRV and RTV immediately so the WGC frame texture and RT have no lingering bindings.
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(Some(&[None]), None);
        }
        Ok(rt_tex.clone())
    }

    /// Runs the HDR scRGB -> sRGB BGRA tonemap pass into `staging`.
    ///
    /// # Safety
    /// Caller guarantees `src_tex` is an `R16G16B16A16_FLOAT` texture at least `crop.x + crop.width` by
    /// `crop.y + crop.height`, and `staging` is a `B8G8R8A8_UNORM` staging texture of size `(crop.width, crop.height)`.
    unsafe fn tonemap_to_staging(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        src_tex: &ID3D11Texture2D,
        crop: Crop,
        sdr_white_scrgb: f32,
        staging: &ID3D11Texture2D,
    ) -> windows::core::Result<()> {
        // SAFETY: forwarded from caller's contract.
        unsafe {
            let rt_tex = self.tonemap_to_rt(device, context, src_tex, crop, sdr_white_scrgb)?;
            context.CopyResource(staging, &rt_tex);
        }
        Ok(())
    }
}

const NV12_HLSL: &[u8] = b"
cbuffer Nv12Params : register(b0) {
    float2 uv_origin;
    float2 uv_size;
    float2 lb_origin;
    float2 lb_size;
    float bt709;
    float3 _pad;
};
Texture2D<float4> srcTex : register(t0);
SamplerState linearSamp : register(s0);

float4 VSMain(uint id : SV_VertexID) : SV_Position {
    float2 uv = float2((id << 1) & 2, id & 2);
    return float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

float3 sample_rgb(float2 dst_px, float2 half_texel) {
    if (dst_px.x < lb_origin.x || dst_px.y < lb_origin.y
        || dst_px.x >= lb_origin.x + lb_size.x
        || dst_px.y >= lb_origin.y + lb_size.y) {
        return float3(0.0, 0.0, 0.0);
    }
    float2 rel = (dst_px - lb_origin + 0.5) / lb_size;
    float2 uv_min = uv_origin + half_texel;
    float2 uv_max = max(uv_min, uv_origin + uv_size - half_texel);
    float2 uv = clamp(uv_origin + rel * uv_size, uv_min, uv_max);
    return srcTex.SampleLevel(linearSamp, uv, 0).rgb * 255.0;
}

float PSY(float4 pos : SV_Position) : SV_Target {
    uint sw, sh;
    srcTex.GetDimensions(sw, sh);
    float2 half_texel = 0.5 / max(float2(sw, sh), 1.0);
    float3 rgb = sample_rgb(floor(pos.xy), half_texel);
    float y = (bt709 >= 0.5)
        ? ((0.182586 * rgb.r + 0.614231 * rgb.g + 0.062007 * rgb.b + 16.0) / 255.0)
        : (((66.0 * rgb.r + 129.0 * rgb.g + 25.0 * rgb.b) / 256.0 + 16.0) / 255.0);
    return saturate(y);
}

float2 PSUV(float4 pos : SV_Position) : SV_Target {
    uint sw, sh;
    srcTex.GetDimensions(sw, sh);
    float2 half_texel = 0.5 / max(float2(sw, sh), 1.0);
    float2 base = floor(pos.xy) * 2.0;
    float3 rgb = 0.25 * (
        sample_rgb(base, half_texel)
        + sample_rgb(base + float2(1.0, 0.0), half_texel)
        + sample_rgb(base + float2(0.0, 1.0), half_texel)
        + sample_rgb(base + float2(1.0, 1.0), half_texel)
    );
    float u = (bt709 >= 0.5)
        ? ((-0.100644 * rgb.r - 0.338572 * rgb.g + 0.439216 * rgb.b + 128.0) / 255.0)
        : (((-38.0 * rgb.r - 74.0 * rgb.g + 112.0 * rgb.b) / 256.0 + 128.0) / 255.0);
    float v = (bt709 >= 0.5)
        ? ((0.439216 * rgb.r - 0.398942 * rgb.g - 0.040274 * rgb.b + 128.0) / 255.0)
        : (((112.0 * rgb.r - 94.0 * rgb.g - 18.0 * rgb.b) / 256.0 + 128.0) / 255.0);
    return float2(saturate(u), saturate(v));
}
";

#[repr(C)]
#[derive(Clone, Copy)]
struct Nv12Params {
    uv_origin: [f32; 2],
    uv_size: [f32; 2],
    lb_origin: [f32; 2],
    lb_size: [f32; 2],
    bt709: f32,
    _pad: [f32; 3],
}

/// Fixed-function D3D11 video processor converting BGRA -> letterboxed BT.601 studio-range NV12.
struct VideoProcConverter {
    /// Cached per-texture input views for the current `generation` (declared first so views drop before
    /// `processor`/`enumerator`/`video_device`). Cleared before `pool.Recreate`, on processor rebuild, and on stop.
    input_views: Vec<(usize, ID3D11VideoProcessorInputView)>,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    video_context1: Option<ID3D11VideoContext1>,
    enumerator: Option<ID3D11VideoProcessorEnumerator>,
    processor: Option<ID3D11VideoProcessor>,
    src_size: (u32, u32),
    dst_size: (u32, u32),
    generation: u64,
}

impl VideoProcConverter {
    fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> windows::core::Result<Self> {
        let video_device: ID3D11VideoDevice = device.cast()?;
        let video_context: ID3D11VideoContext = context.cast()?;
        let video_context1: Option<ID3D11VideoContext1> = context.cast().ok();
        Ok(Self {
            input_views: Vec::with_capacity(MAX_VPIV_CACHE),
            video_device,
            video_context,
            video_context1,
            enumerator: None,
            processor: None,
            src_size: (0, 0),
            dst_size: (0, 0),
            generation: 0,
        })
    }

    fn clear_input_views(&mut self) {
        self.input_views.clear();
    }

    fn ensure_processor(
        &mut self,
        src_size: (u32, u32),
        dst_size: (u32, u32),
    ) -> windows::core::Result<()> {
        if self.processor.is_some() && self.src_size == src_size && self.dst_size == dst_size {
            return Ok(());
        }
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            InputWidth: src_size.0,
            InputHeight: src_size.1,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: 60,
                Denominator: 1,
            },
            OutputWidth: dst_size.0,
            OutputHeight: dst_size.1,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        // SAFETY: queries fixed-function D3D11 video processor format support and creates processor state.
        unsafe {
            let enumerator = self.video_device.CreateVideoProcessorEnumerator(&desc)?;
            let in_flags = enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_B8G8R8A8_UNORM)?;
            let out_flags = enumerator.CheckVideoProcessorFormat(DXGI_FORMAT_NV12)?;
            if (in_flags & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_INPUT.0 as u32) == 0
                || (out_flags & D3D11_VIDEO_PROCESSOR_FORMAT_SUPPORT_OUTPUT.0 as u32) == 0
            {
                return Err(e_fail());
            }
            let processor = self.video_device.CreateVideoProcessor(&enumerator, 0)?;
            self.video_context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            self.video_context
                .VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let bt709 = crate::picture::is_hd_bt709(dst_size.1);
            if let Some(ctx1) = &self.video_context1 {
                ctx1.VideoProcessorSetStreamColorSpace1(
                    &processor,
                    0,
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                );
                ctx1.VideoProcessorSetOutputColorSpace1(
                    &processor,
                    if bt709 {
                        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
                    } else {
                        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601
                    },
                );
            } else {
                // D3D11_VIDEO_PROCESSOR_COLOR_SPACE: bit 2 is YCbCr_Matrix (0 = BT.601, 1 = BT.709);
                // bits 4..5 are Nominal_Range (1 = 16..235, 2 = 0..255); RGB_Range = 0 (full 0..255).
                let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 2 << 4 };
                let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: (1 << 4) | if bt709 { 1 << 2 } else { 0 },
                };
                self.video_context
                    .VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
                self.video_context
                    .VideoProcessorSetOutputColorSpace(&processor, &out_cs);
            }
            // Studio-range BT.601 black (Y=16, Cb=128, Cr=128) so letterbox bars match `convert.rs` instead of
            // writing out-of-range superblack Y=0 on drivers that skip nominal-range mapping for RGBA backgrounds.
            let bg = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    YCbCr: D3D11_VIDEO_COLOR_YCbCrA {
                        Y: 16.0 / 255.0,
                        Cb: 128.0 / 255.0,
                        Cr: 128.0 / 255.0,
                        A: 1.0,
                    },
                },
            };
            self.video_context
                .VideoProcessorSetOutputBackgroundColor(&processor, true, &bg);
            self.input_views.clear();
            self.enumerator = Some(enumerator);
            self.processor = Some(processor);
            self.src_size = src_size;
            self.dst_size = dst_size;
            self.generation = self.generation.wrapping_add(1);
        }
        Ok(())
    }

    unsafe fn convert(
        &mut self,
        src_tex: &ID3D11Texture2D,
        src_size: (u32, u32),
        crop: Crop,
        dst_size: (u32, u32),
        lb: (u32, u32, u32, u32),
        slot: &mut Nv12Slot,
    ) -> windows::core::Result<()> {
        self.ensure_processor(src_size, dst_size)?;
        let (Some(enumerator), Some(processor)) = (&self.enumerator, &self.processor) else {
            return Err(e_fail());
        };
        // SAFETY: `slot` is exclusively owned (`Arc::strong_count == 1`, `com_refcount <= idle_refcount`); transient
        // input view is unwrapped out of `ManuallyDrop` immediately after `VideoProcessorBlt`.
        unsafe {
            if slot
                .vpov
                .as_ref()
                .is_none_or(|(gen_id, _)| *gen_id != self.generation)
            {
                slot.vpov = None;
                let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut vpov = None;
                self.video_device.CreateVideoProcessorOutputView(
                    &slot.texture,
                    enumerator,
                    &out_desc,
                    Some(&mut vpov),
                )?;
                slot.vpov = Some((self.generation, vpov.ok_or_else(e_fail)?));
                slot.idle_refcount = com_refcount(&slot.texture);
            }
            let Some((_, vpov)) = slot.vpov.as_ref() else {
                return Err(e_fail());
            };
            let src_raw = src_tex.as_raw() as usize;
            let vpiv = if let Some((_, cached)) =
                self.input_views.iter().find(|(raw, _)| *raw == src_raw)
            {
                cached.clone()
            } else {
                let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                let mut created = None;
                self.video_device.CreateVideoProcessorInputView(
                    src_tex,
                    enumerator,
                    &in_desc,
                    Some(&mut created),
                )?;
                let created = created.ok_or_else(e_fail)?;
                if self.input_views.len() >= MAX_VPIV_CACHE {
                    self.input_views.remove(0);
                }
                // Holding the view keeps the underlying D3D11 texture allocation alive while cached,
                // so `src_raw` cannot be reused by a different texture before eviction/clear.
                self.input_views.push((src_raw, created.clone()));
                created
            };
            let src_rect = RECT {
                left: crop.x as i32,
                top: crop.y as i32,
                right: (crop.x + crop.width) as i32,
                bottom: (crop.y + crop.height) as i32,
            };
            let dst_rect = RECT {
                left: lb.0 as i32,
                top: lb.1 as i32,
                right: (lb.0 + lb.2) as i32,
                bottom: (lb.1 + lb.3) as i32,
            };
            let target_rect = RECT {
                left: 0,
                top: 0,
                right: dst_size.0 as i32,
                bottom: dst_size.1 as i32,
            };
            self.video_context.VideoProcessorSetStreamSourceRect(
                processor,
                0,
                true,
                Some(&raw const src_rect),
            );
            self.video_context.VideoProcessorSetStreamDestRect(
                processor,
                0,
                true,
                Some(&raw const dst_rect),
            );
            self.video_context.VideoProcessorSetOutputTargetRect(
                processor,
                true,
                Some(&raw const target_rect),
            );
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(vpiv)),
                ..Default::default()
            };
            let res = self.video_context.VideoProcessorBlt(
                processor,
                vpov,
                0,
                std::slice::from_ref(&stream),
            );
            drop(ManuallyDrop::into_inner(stream.pInputSurface));
            res
        }
    }
}

/// Two-pass HLSL fallback converting BGRA -> letterboxed BT.601 limited-range NV12 (`R8_UNORM` Y + `R8G8_UNORM` UV).
struct HlslNv12Converter {
    vs: ID3D11VertexShader,
    ps_y: ID3D11PixelShader,
    ps_uv: ID3D11PixelShader,
    rs: ID3D11RasterizerState,
    sampler: ID3D11SamplerState,
    cb: ID3D11Buffer,
}

impl HlslNv12Converter {
    fn new(device: &ID3D11Device) -> windows::core::Result<Self> {
        let vs_blob = compile_hlsl_source(NV12_HLSL, b"VSMain\0", b"vs_5_0\0", 0)?;
        let ps_y_blob = compile_hlsl_source(NV12_HLSL, b"PSY\0", b"ps_5_0\0", 0)?;
        let ps_uv_blob = compile_hlsl_source(NV12_HLSL, b"PSUV\0", b"ps_5_0\0", 0)?;
        // SAFETY: shader blobs come directly from `D3DCompile` above and outlive creation.
        unsafe {
            let mut vs = None;
            device.CreateVertexShader(
                std::slice::from_raw_parts(
                    vs_blob.GetBufferPointer().cast::<u8>(),
                    vs_blob.GetBufferSize(),
                ),
                None,
                Some(&mut vs),
            )?;
            let mut ps_y = None;
            device.CreatePixelShader(
                std::slice::from_raw_parts(
                    ps_y_blob.GetBufferPointer().cast::<u8>(),
                    ps_y_blob.GetBufferSize(),
                ),
                None,
                Some(&mut ps_y),
            )?;
            let mut ps_uv = None;
            device.CreatePixelShader(
                std::slice::from_raw_parts(
                    ps_uv_blob.GetBufferPointer().cast::<u8>(),
                    ps_uv_blob.GetBufferSize(),
                ),
                None,
                Some(&mut ps_uv),
            )?;
            let rs_desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                DepthClipEnable: false.into(),
                ..Default::default()
            };
            let mut rs = None;
            device.CreateRasterizerState(&rs_desc, Some(&mut rs))?;
            let samp_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&samp_desc, Some(&mut sampler))?;
            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Nv12Params>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut cb = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut cb))?;
            Ok(Self {
                vs: vs.ok_or_else(e_fail)?,
                ps_y: ps_y.ok_or_else(e_fail)?,
                ps_uv: ps_uv.ok_or_else(e_fail)?,
                rs: rs.ok_or_else(e_fail)?,
                sampler: sampler.ok_or_else(e_fail)?,
                cb: cb.ok_or_else(e_fail)?,
            })
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn convert(
        &self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        src_tex: &ID3D11Texture2D,
        src_size: (u32, u32),
        crop: Crop,
        dst_size: (u32, u32),
        lb: (u32, u32, u32, u32),
        slot: &mut Nv12Slot,
    ) -> windows::core::Result<()> {
        // SAFETY: `slot` is exclusively owned; `R8_UNORM` and `R8G8_UNORM` RTVs bind luma/chroma planes of NV12.
        unsafe {
            if slot.y_rtv.is_none() || slot.uv_rtv.is_none() {
                let y_desc = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: DXGI_FORMAT_R8_UNORM,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                    },
                };
                let uv_desc = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: DXGI_FORMAT_R8G8_UNORM,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 },
                    },
                };
                let mut y_rtv = None;
                let mut uv_rtv = None;
                device.CreateRenderTargetView(&slot.texture, Some(&y_desc), Some(&mut y_rtv))?;
                device.CreateRenderTargetView(&slot.texture, Some(&uv_desc), Some(&mut uv_rtv))?;
                slot.y_rtv = Some(y_rtv.ok_or_else(e_fail)?);
                slot.uv_rtv = Some(uv_rtv.ok_or_else(e_fail)?);
                slot.idle_refcount = com_refcount(&slot.texture);
            }
            let (Some(y_rtv), Some(uv_rtv)) = (&slot.y_rtv, &slot.uv_rtv) else {
                return Err(e_fail());
            };
            let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut srv = None;
            device.CreateShaderResourceView(src_tex, Some(&srv_desc), Some(&mut srv))?;
            let (sw, sh) = (src_size.0.max(1) as f32, src_size.1.max(1) as f32);
            let params = Nv12Params {
                uv_origin: [crop.x as f32 / sw, crop.y as f32 / sh],
                uv_size: [crop.width as f32 / sw, crop.height as f32 / sh],
                lb_origin: [lb.0 as f32, lb.1 as f32],
                lb_size: [lb.2.max(1) as f32, lb.3.max(1) as f32],
                bt709: if crate::picture::is_hd_bt709(dst_size.1) {
                    1.0
                } else {
                    0.0
                },
                _pad: [0.0; 3],
            };
            let vp_y = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: dst_size.0 as f32,
                Height: dst_size.1 as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            let vp_uv = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: (dst_size.0 / 2) as f32,
                Height: (dst_size.1 / 2) as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            context.UpdateSubresource(&self.cb, 0, None, (&raw const params).cast(), 0, 0);
            context.RSSetState(&self.rs);
            context.IASetInputLayout(None);
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vs, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            context.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            context.PSSetShaderResources(0, Some(&[srv]));
            // Pass 1: full-resolution luma (R8_UNORM).
            context.OMSetRenderTargets(Some(&[Some(y_rtv.clone())]), None);
            context.RSSetViewports(Some(&[vp_y]));
            context.PSSetShader(&self.ps_y, None);
            context.Draw(3, 0);
            // Pass 2: half-resolution interleaved chroma (R8G8_UNORM).
            context.OMSetRenderTargets(Some(&[Some(uv_rtv.clone())]), None);
            context.RSSetViewports(Some(&[vp_uv]));
            context.PSSetShader(&self.ps_uv, None);
            context.Draw(3, 0);
            // Unbind SRV and RTV immediately so WGC surfaces and pooled NV12 slots have zero lingering bindings.
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(Some(&[None]), None);
        }
        Ok(())
    }
}

enum Nv12Backend {
    VideoProc(VideoProcConverter),
    Hlsl(HlslNv12Converter),
}

/// GPU BGRA -> letterboxed `DXGI_FORMAT_NV12` converter and lazily allocated texture pool.
pub(crate) struct GpuNv12Pipeline {
    capture_id: u64,
    out_width: u32,
    out_height: u32,
    backend: Nv12Backend,
    slots: Vec<Arc<Nv12Slot>>,
    share: Option<CaptureShareSync>,
    same_device_sync: SameDeviceSlotSync,
}

impl GpuNv12Pipeline {
    #[cfg(test)]
    pub(crate) fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        out_width: u32,
        out_height: u32,
    ) -> windows::core::Result<Self> {
        Self::new_with_share(device, context, out_width, out_height, None)
    }

    fn new_with_share(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        out_width: u32,
        out_height: u32,
        share: Option<CaptureShareSync>,
    ) -> windows::core::Result<Self> {
        if out_width < 2
            || out_height < 2
            || !out_width.is_multiple_of(2)
            || !out_height.is_multiple_of(2)
        {
            return Err(e_fail());
        }
        let backend = match VideoProcConverter::new(device, context) {
            Ok(vpe) => Nv12Backend::VideoProc(vpe),
            Err(_) => Nv12Backend::Hlsl(HlslNv12Converter::new(device)?),
        };
        let same_device_sync = SameDeviceSlotSync::new(device, context);
        Ok(Self {
            capture_id: 0,
            out_width,
            out_height,
            backend,
            slots: Vec::with_capacity(MAX_NV12_SLOTS),
            share,
            same_device_sync,
        })
    }

    fn set_capture_id(&mut self, capture_id: u64) {
        self.capture_id = capture_id;
    }

    fn create_slot(&self, device: &ID3D11Device) -> windows::core::Result<Arc<Nv12Slot>> {
        if let Some(share) = self.share.as_ref() {
            // SAFETY: creates a fence-synced shared NT NV12 texture on `device` and opens it on the dedicated encode
            // device matched to the same adapter LUID.
            unsafe {
                let (texture, encode_texture, shared_handle) = create_shared_nv12_pair(
                    device,
                    &share.encode_device1,
                    self.out_width,
                    self.out_height,
                )?;
                let idle_refcount = com_refcount(&texture);
                let encode_idle_refcount = com_refcount(&encode_texture);
                return Ok(Arc::new(Nv12Slot {
                    vpov: None,
                    y_rtv: None,
                    uv_rtv: None,
                    texture,
                    idle_refcount,
                    encode_texture: Some(encode_texture),
                    encode_idle_refcount,
                    _shared_handle: Some(shared_handle),
                    ready_value: AtomicU64::new(0),
                    release_value: AtomicU64::new(0),
                    release_pending: AtomicBool::new(false),
                    done_query: Mutex::new(None),
                }));
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: self.out_width,
            Height: self.out_height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        // SAFETY: creates a default-pool NV12 texture on `device` suitable for VPE/RTV writes and MF encoder reads.
        unsafe {
            let mut tex = None;
            device.CreateTexture2D(&desc, None, Some(&mut tex))?;
            let texture = tex.ok_or_else(e_fail)?;
            let idle_refcount = com_refcount(&texture);
            Ok(Arc::new(Nv12Slot {
                vpov: None,
                y_rtv: None,
                uv_rtv: None,
                texture,
                idle_refcount,
                encode_texture: None,
                encode_idle_refcount: 0,
                _shared_handle: None,
                ready_value: AtomicU64::new(0),
                release_value: AtomicU64::new(0),
                release_pending: AtomicBool::new(false),
                done_query: Mutex::new(None),
            }))
        }
    }

    fn clear_input_views(&mut self) {
        if let Nv12Backend::VideoProc(vpe) = &mut self.backend {
            vpe.clear_input_views();
        }
    }

    fn slot_is_idle(&self, slot: &Arc<Nv12Slot>, context: &ID3D11DeviceContext) -> bool {
        if Arc::strong_count(slot) != 1 {
            return false;
        }
        if slot.release_pending.load(Ordering::Acquire) {
            return false;
        }
        // SAFETY: queries public COM refcounts to confirm the async MF encoder has released this texture.
        if unsafe { com_refcount(&slot.texture) } > slot.idle_refcount {
            return false;
        }
        if let Some(enc_tex) = slot.encode_texture.as_ref() {
            // SAFETY: queries public COM refcount on the opened cross-device encode texture.
            if unsafe { com_refcount(enc_tex) } > slot.encode_idle_refcount {
                return false;
            }
        }
        if let Some(share) = self.share.as_ref() {
            let ready = slot.ready_value.load(Ordering::Acquire);
            if ready > 0 {
                // SAFETY: lock-free GPU completion poll; never blocks.
                let done = unsafe { share.ready_fence.GetCompletedValue() };
                if done != u64::MAX && done < ready {
                    return false;
                }
            }
            let release = slot.release_value.load(Ordering::Acquire);
            if release > 0 {
                // SAFETY: lock-free GPU completion poll on the shared encode->capture release fence.
                let done = unsafe { share.release_fence.GetCompletedValue() };
                if done != u64::MAX && done < release {
                    return false;
                }
            }
            true
        } else {
            self.same_device_sync.is_slot_complete(context, slot)
        }
    }

    fn has_idle_slot(&self, context: &ID3D11DeviceContext) -> bool {
        self.slots.len() < MAX_NV12_SLOTS
            || self
                .slots
                .iter()
                .any(|slot| self.slot_is_idle(slot, context))
    }

    fn acquire_idle_index(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
    ) -> windows::core::Result<Option<usize>> {
        for (idx, slot) in self.slots.iter().enumerate() {
            if self.slot_is_idle(slot, context) {
                return Ok(Some(idx));
            }
        }
        if self.slots.len() < MAX_NV12_SLOTS {
            self.slots.push(self.create_slot(device)?);
            return Ok(Some(self.slots.len() - 1));
        }
        Ok(None)
    }

    /// Signals `ready_fence` on the capture context for `frame` in separate-device mode (caller must `Flush()` right
    /// afterward so the encode device never waits on an unsubmitted signal).
    unsafe fn signal_ready_for_encode(&mut self, frame: &GpuFrame) {
        if let Some(share) = self.share.as_mut() {
            // The same ready fence is reused when converting on the GPU
            // resumes. Reissuing an old value would satisfy Wait before the
            // new texture had finished writing. The reader serializes Signal.
            let value = share.next_ready.fetch_add(1, Ordering::Relaxed) + 1;
            // SAFETY: called under `reader` lock right after `VideoProcessorBlt` / HLSL draw, before `Flush()`.
            if unsafe { share.capture_context4.Signal(&share.ready_fence, value) }.is_ok() {
                frame.slot.ready_value.store(value, Ordering::Release);
            }
        }
    }

    /// Marks `slot` submitted to the encoder in same-device fallback mode so reuse waits on GPU completion.
    unsafe fn mark_same_device_encoded(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        slot: &Nv12Slot,
    ) {
        // SAFETY: forwarded from caller holding `reader` lock.
        unsafe {
            self.same_device_sync.mark_submitted(device, context, slot);
        }
    }

    /// Converts `crop` of `src_tex` (`DXGI_FORMAT_B8G8R8A8_UNORM`) into an idle pooled `DXGI_FORMAT_NV12` slot.
    /// Returns `Ok(None)` when all pooled slots are still held by the worker or hardware encoder.
    pub(crate) unsafe fn convert(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        src_tex: &ID3D11Texture2D,
        src_size: (u32, u32),
        crop: Crop,
    ) -> windows::core::Result<Option<GpuFrame>> {
        let Some(index) = self.acquire_idle_index(device, context)? else {
            return Ok(None);
        };
        let dst_size = (self.out_width, self.out_height);
        let lb = letterbox_rect(crop.width, crop.height, self.out_width, self.out_height);
        let Some(slot_mut) = Arc::get_mut(&mut self.slots[index]) else {
            return Ok(None);
        };
        // SAFETY: `slot_mut` is exclusively owned; `src_tex` belongs to `device` and stays alive during this call.
        let res = unsafe {
            match &mut self.backend {
                Nv12Backend::VideoProc(vpe) => {
                    match vpe.convert(src_tex, src_size, crop, dst_size, lb, slot_mut) {
                        Ok(()) => Ok(()),
                        Err(vpe_err) => {
                            tracing::debug!(
                                "D3D11 video processor NV12 conversion unavailable ({vpe_err}); switching to HLSL"
                            );
                            let hlsl = HlslNv12Converter::new(device)?;
                            slot_mut.vpov = None;
                            slot_mut.idle_refcount = com_refcount(&slot_mut.texture);
                            hlsl.convert(
                                device, context, src_tex, src_size, crop, dst_size, lb, slot_mut,
                            )?;
                            self.backend = Nv12Backend::Hlsl(hlsl);
                            Ok(())
                        }
                    }
                }
                Nv12Backend::Hlsl(hlsl) => hlsl.convert(
                    device, context, src_tex, src_size, crop, dst_size, lb, slot_mut,
                ),
            }
        };
        res?;
        let frame = GpuFrame {
            capture_id: self.capture_id,
            slot: Arc::clone(&self.slots[index]),
            out_width: self.out_width,
            out_height: self.out_height,
            content_rect: lb,
        };
        Ok(Some(frame))
    }
}

/// Persistent 2-slot double-buffered `D3D11_USAGE_STAGING` NV12 ring eliminating per-frame `CreateTexture2D` and
/// blocking `Map(READ, 0)` stalls on local preview readbacks.
struct Nv12StagingRing {
    width: u32,
    height: u32,
    slots: [ID3D11Texture2D; 2],
    state: StagingRingState,
}

impl Nv12StagingRing {
    fn ensure<'a>(
        slot: &'a mut Option<Self>,
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<&'a mut Self> {
        let recreate = slot
            .as_ref()
            .is_none_or(|existing| existing.width != width || existing.height != height);
        if recreate {
            *slot = None;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let make = || -> Result<ID3D11Texture2D> {
                let mut tex = None;
                // SAFETY: creates a persistent readback staging texture on `device`.
                unsafe {
                    device
                        .CreateTexture2D(&desc, None, Some(&mut tex))
                        .map_err(|e| Error::failed(format!("NV12 staging texture: {e}")))?;
                }
                tex.ok_or_else(|| Error::failed("NV12 staging texture was null"))
            };
            *slot = Some(Self {
                width,
                height,
                slots: [make()?, make()?],
                state: StagingRingState::default(),
            });
        }
        slot.as_mut()
            .ok_or_else(|| Error::failed("NV12 staging ring missing"))
    }
}

unsafe fn pack_mapped_nv12(
    mapped: &D3D11_MAPPED_SUBRESOURCE,
    width: u32,
    height: u32,
    packed_len: usize,
    out: &mut Vec<u8>,
) -> bool {
    if mapped.pData.is_null() {
        return false;
    }
    let stride = mapped.RowPitch as usize;
    let (w, h) = (width as usize, height as usize);
    let Some(luma_len) = stride.checked_mul(h) else {
        return false;
    };
    let chroma_rows = h / 2;
    let Some(total) = h
        .checked_add(chroma_rows)
        .and_then(|r| stride.checked_mul(r))
    else {
        return false;
    };
    // SAFETY: caller holds an active `D3D11_MAP_READ` mapping covering `total` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total) };
    let (luma, chroma) = bytes.split_at(luma_len);
    out.clear();
    if out.capacity() < packed_len {
        out.reserve(packed_len - out.len());
    }
    pack_plane(out, luma, stride, w, h).is_some()
        && pack_plane(out, chroma, stride, w, chroma_rows).is_some()
        && out.len() == packed_len
}

/// One-shot synchronous NV12 readback used ONLY on rare mid-stream GPU->CPU encoder failure fallback and unit tests.
unsafe fn read_nv12_texture(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    width: u32,
    height: u32,
    out: &mut Vec<u8>,
) -> Result<()> {
    let packed_len = Layout::Nv12
        .len(width, height)
        .ok_or_else(|| Error::invalid("invalid NV12 dimensions"))?;
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    // SAFETY: `texture` belongs to `device`; transient staging texture frees immediately after Unmap.
    unsafe {
        let mut staging = None;
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .map_err(|e| Error::failed(format!("NV12 staging texture: {e}")))?;
        let staging = staging.ok_or_else(|| Error::failed("NV12 staging texture was null"))?;
        context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| Error::failed(format!("NV12 staging map: {e}")))?;
        let packed = pack_mapped_nv12(&mapped, width, height, packed_len, out);
        context.Unmap(&staging, 0);
        if !packed {
            return Err(Error::failed("NV12 staging readback layout mismatch"));
        }
        Ok(())
    }
}

/// Persistent fixed-function VPE preview downscaler + 2-slot `D3D11_USAGE_STAGING` BGRA ring with non-blocking
/// `D3D11_MAP_FLAG_DO_NOT_WAIT` readback. Eliminates per-call VPE/RT/staging creation and synchronous CPU stalls.
struct PreviewVpeState {
    vpov: ID3D11VideoProcessorOutputView,
    rt: ID3D11Texture2D,
    staging: [ID3D11Texture2D; 2],
    processor: ID3D11VideoProcessor,
    enumerator: ID3D11VideoProcessorEnumerator,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    src_size: (u32, u32),
    dst_size: (u32, u32),
    state: StagingRingState,
    last_queued: Option<Instant>,
}

impl PreviewVpeState {
    fn ensure<'a>(
        slot: &'a mut Option<Self>,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        src_size: (u32, u32),
        dst_size: (u32, u32),
    ) -> std::result::Result<&'a mut Self, ()> {
        let recreate = slot
            .as_ref()
            .is_none_or(|existing| existing.src_size != src_size || existing.dst_size != dst_size);
        if recreate {
            *slot = None;
            let video_device: ID3D11VideoDevice = device.cast().map_err(|_| ())?;
            let video_context: ID3D11VideoContext = context.cast().map_err(|_| ())?;
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: DXGI_RATIONAL {
                    Numerator: 30,
                    Denominator: 1,
                },
                InputWidth: src_size.0,
                InputHeight: src_size.1,
                OutputFrameRate: DXGI_RATIONAL {
                    Numerator: 30,
                    Denominator: 1,
                },
                OutputWidth: dst_size.0,
                OutputHeight: dst_size.1,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            // SAFETY: creates small persistent (<= 640x360) BGRA preview target, VPE state, and 2-slot staging ring.
            let created = unsafe {
                let enumerator = video_device
                    .CreateVideoProcessorEnumerator(&desc)
                    .map_err(|_| ())?;
                let processor = video_device
                    .CreateVideoProcessor(&enumerator, 0)
                    .map_err(|_| ())?;
                video_context.VideoProcessorSetStreamFrameFormat(
                    &processor,
                    0,
                    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                );
                video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
                let src_bt709 = crate::picture::is_hd_bt709(src_size.1);
                if let Ok(ctx1) = context.cast::<ID3D11VideoContext1>() {
                    ctx1.VideoProcessorSetStreamColorSpace1(
                        &processor,
                        0,
                        if src_bt709 {
                            DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
                        } else {
                            DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601
                        },
                    );
                    ctx1.VideoProcessorSetOutputColorSpace1(
                        &processor,
                        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                    );
                } else {
                    let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                        _bitfield: (1 << 4) | if src_bt709 { 1 << 2 } else { 0 },
                    };
                    let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 2 << 4 };
                    video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
                    video_context.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
                }
                let rt_desc = D3D11_TEXTURE2D_DESC {
                    Width: dst_size.0,
                    Height: dst_size.1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut rt = None;
                device
                    .CreateTexture2D(&rt_desc, None, Some(&mut rt))
                    .map_err(|_| ())?;
                let rt = rt.ok_or(())?;
                let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut vpov = None;
                video_device
                    .CreateVideoProcessorOutputView(&rt, &enumerator, &out_desc, Some(&mut vpov))
                    .map_err(|_| ())?;
                let vpov = vpov.ok_or(())?;
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..rt_desc
                };
                let make_staging = || -> std::result::Result<ID3D11Texture2D, ()> {
                    let mut tex = None;
                    device
                        .CreateTexture2D(&staging_desc, None, Some(&mut tex))
                        .map_err(|_| ())?;
                    tex.ok_or(())
                };
                Self {
                    vpov,
                    rt,
                    staging: [make_staging()?, make_staging()?],
                    processor,
                    enumerator,
                    video_device,
                    video_context,
                    src_size,
                    dst_size,
                    state: StagingRingState::default(),
                    last_queued: None,
                }
            };
            *slot = Some(created);
        }
        slot.as_mut().ok_or(())
    }

    /// Queues a VPE downscale + `CopyResource` into an idle ring slot when available, using a transient input view so
    /// cached `Nv12Slot::idle_refcount` is never elevated.
    unsafe fn queue_blit(
        &mut self,
        context: &ID3D11DeviceContext,
        gpu: &GpuFrame,
    ) -> std::result::Result<(), ()> {
        if self
            .last_queued
            .is_some_and(|at| at.elapsed() > PREVIEW_STALE_AGE)
        {
            self.state.reset();
        }
        let Some(write_idx) = self.state.free_slot() else {
            return Ok(());
        };
        let (pw, ph) = self.dst_size;
        let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV {
                    MipSlice: 0,
                    ArraySlice: 0,
                },
            },
        };
        // SAFETY: `gpu.texture()` belongs to the capture device; transient VPIV drops immediately after `VideoProcessorBlt`.
        unsafe {
            let mut vpiv = None;
            self.video_device
                .CreateVideoProcessorInputView(
                    gpu.texture(),
                    &self.enumerator,
                    &in_desc,
                    Some(&mut vpiv),
                )
                .map_err(|_| ())?;
            let (lx, ly, lw, lh) = gpu.content_rect;
            let src_rect = RECT {
                left: lx as i32,
                top: ly as i32,
                right: (lx + lw.max(1)) as i32,
                bottom: (ly + lh.max(1)) as i32,
            };
            let dst_rect = RECT {
                left: 0,
                top: 0,
                right: pw as i32,
                bottom: ph as i32,
            };
            self.video_context.VideoProcessorSetStreamSourceRect(
                &self.processor,
                0,
                true,
                Some(&raw const src_rect),
            );
            self.video_context.VideoProcessorSetStreamDestRect(
                &self.processor,
                0,
                true,
                Some(&raw const dst_rect),
            );
            self.video_context.VideoProcessorSetOutputTargetRect(
                &self.processor,
                true,
                Some(&raw const dst_rect),
            );
            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(vpiv),
                ..Default::default()
            };
            let blit = self.video_context.VideoProcessorBlt(
                &self.processor,
                &self.vpov,
                0,
                std::slice::from_ref(&stream),
            );
            drop(ManuallyDrop::into_inner(stream.pInputSurface));
            blit.map_err(|_| ())?;
            context.CopyResource(&self.staging[write_idx], &self.rt);
            context.Flush();
        }
        self.state.mark_queued(write_idx);
        self.last_queued = Some(Instant::now());
        Ok(())
    }

    #[cfg(test)]
    unsafe fn step_nonblocking(
        &mut self,
        context: &ID3D11DeviceContext,
        gpu: &GpuFrame,
    ) -> std::result::Result<Option<Picture>, ()> {
        // SAFETY: forwarded from caller holding exclusive context access in unit tests.
        unsafe {
            self.queue_blit(context, gpu)?;
            let Some(read_idx) = self.state.ready_candidate() else {
                return Ok(None);
            };
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            match context.Map(
                &self.staging[read_idx],
                0,
                D3D11_MAP_READ,
                D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                Some(&mut mapped),
            ) {
                Ok(()) => {
                    let (pw, ph) = self.dst_size;
                    let pic = swizzle_mapped_bgra(&mapped, pw, ph);
                    context.Unmap(&self.staging[read_idx], 0);
                    self.state.mark_consumed(read_idx);
                    Ok(pic)
                }
                Err(err) if err.code() == DXGI_ERROR_WAS_STILL_DRAWING => Ok(None),
                Err(_) => {
                    self.state.mark_consumed(read_idx);
                    Err(())
                }
            }
        }
    }
}

unsafe fn swizzle_mapped_bgra(
    mapped: &D3D11_MAPPED_SUBRESOURCE,
    pw: u32,
    ph: u32,
) -> Option<Picture> {
    let row_bytes = pw as usize * 4;
    let pitch = mapped.RowPitch as usize;
    if mapped.pData.is_null() || pitch < row_bytes {
        return None;
    }
    let mut out = vec![0u8; row_bytes * ph as usize];
    let src = mapped.pData.cast::<u8>();
    for y in 0..ph as usize {
        // SAFETY: caller holds an active `D3D11_MAP_READ` mapping of `(pw, ph)` BGRA with `RowPitch == pitch`.
        let srow = unsafe { std::slice::from_raw_parts(src.add(y * pitch), row_bytes) };
        let drow = &mut out[y * row_bytes..(y + 1) * row_bytes];
        for (spx, dpx) in srow.chunks_exact(4).zip(drow.chunks_exact_mut(4)) {
            dpx[0] = spx[2];
            dpx[1] = spx[1];
            dpx[2] = spx[0];
            dpx[3] = 255;
        }
    }
    Some(Picture::from_bytes(pw, ph, Layout::Rgba, out))
}

fn nv12_preview_cpu(nv12: &[u8], gpu: &GpuFrame, pw: u32, ph: u32) -> Option<Picture> {
    let (w, h) = (gpu.out_width as usize, gpu.out_height as usize);
    let y_len = w.checked_mul(h)?;
    if nv12.len() < y_len + y_len / 2 {
        return None;
    }
    let (y_plane, uv_plane) = nv12.split_at(y_len);
    let (lx, ly, lw, lh) = (
        gpu.content_rect.0 as usize,
        gpu.content_rect.1 as usize,
        gpu.content_rect.2.max(1) as usize,
        gpu.content_rect.3.max(1) as usize,
    );
    let bt709 = crate::picture::is_hd_bt709(gpu.out_height);
    let mut out = vec![0u8; pw as usize * ph as usize * 4];
    for dy in 0..ph as usize {
        let sy = (ly + dy * lh / ph as usize).min(h - 1);
        let uv_row = (sy / 2) * w;
        let y_row = sy * w;
        for dx in 0..pw as usize {
            let sx = (lx + dx * lw / pw as usize).min(w - 1);
            let c = i32::from(y_plane[y_row + sx]) - 16;
            let uv_off = uv_row + (sx & !1);
            let d = i32::from(uv_plane[uv_off]) - 128;
            let e = i32::from(uv_plane[uv_off + 1]) - 128;
            let off = (dy * pw as usize + dx) * 4;
            if bt709 {
                out[off] = ((298 * c + 459 * e + 128) >> 8).clamp(0, 255) as u8;
                out[off + 1] = ((298 * c - 55 * d - 136 * e + 128) >> 8).clamp(0, 255) as u8;
                out[off + 2] = ((298 * c + 541 * d + 128) >> 8).clamp(0, 255) as u8;
            } else {
                out[off] = ((298 * c + 409 * e + 128) >> 8).clamp(0, 255) as u8;
                out[off + 1] = ((298 * c - 100 * d - 208 * e + 128) >> 8).clamp(0, 255) as u8;
                out[off + 2] = ((298 * c + 516 * d + 128) >> 8).clamp(0, 255) as u8;
            }
            out[off + 3] = 255;
        }
    }
    Some(Picture::from_bytes(pw, ph, Layout::Rgba, out))
}

const SPARSE_NV12_GRID: u32 = 16;

enum BlackSampleBackend {
    /// Fixed-function VPE downscale from NV12 `content_rect` into a `64x36` BGRA render target + single staging slot.
    Vpe {
        vpov: ID3D11VideoProcessorOutputView,
        rt: ID3D11Texture2D,
        staging: ID3D11Texture2D,
        processor: ID3D11VideoProcessor,
        enumerator: ID3D11VideoProcessorEnumerator,
        video_device: ID3D11VideoDevice,
        video_context: ID3D11VideoContext,
        src_size: (u32, u32),
    },
    /// Fallback when VPE is unavailable: copies a 16x16 sparse grid of 2x2 NV12 blocks into a 32x32 NV12 staging texture.
    Nv12Grid { staging: ID3D11Texture2D },
}

/// Tiny (`<= 9 KiB`) non-blocking GPU sampler for detecting black / cursor-only WGC window pictures without a
/// full-resolution CPU readback. Dropped as soon as the first non-black picture is seen.
struct BlackSampleState {
    backend: BlackSampleBackend,
    pending: Option<(u32, u32)>,
}

impl BlackSampleState {
    fn create_vpe(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        src_size: (u32, u32),
    ) -> std::result::Result<BlackSampleBackend, ()> {
        let video_device: ID3D11VideoDevice = device.cast().map_err(|_| ())?;
        let video_context: ID3D11VideoContext = context.cast().map_err(|_| ())?;
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: DXGI_RATIONAL {
                Numerator: 30,
                Denominator: 1,
            },
            InputWidth: src_size.0,
            InputHeight: src_size.1,
            OutputFrameRate: DXGI_RATIONAL {
                Numerator: 30,
                Denominator: 1,
            },
            OutputWidth: GPU_SAMPLE_WIDTH,
            OutputHeight: GPU_SAMPLE_HEIGHT,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        // SAFETY: creates a tiny 64x36 BGRA render target and single staging texture on the live capture device.
        unsafe {
            let enumerator = video_device
                .CreateVideoProcessorEnumerator(&desc)
                .map_err(|_| ())?;
            let processor = video_device
                .CreateVideoProcessor(&enumerator, 0)
                .map_err(|_| ())?;
            video_context.VideoProcessorSetStreamFrameFormat(
                &processor,
                0,
                D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            );
            video_context.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let src_bt709 = crate::picture::is_hd_bt709(src_size.1);
            if let Ok(ctx1) = context.cast::<ID3D11VideoContext1>() {
                ctx1.VideoProcessorSetStreamColorSpace1(
                    &processor,
                    0,
                    if src_bt709 {
                        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
                    } else {
                        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601
                    },
                );
                ctx1.VideoProcessorSetOutputColorSpace1(
                    &processor,
                    DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
                );
            } else {
                let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                    _bitfield: (1 << 4) | if src_bt709 { 1 << 2 } else { 0 },
                };
                let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 2 << 4 };
                video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
                video_context.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
            }
            let rt_desc = D3D11_TEXTURE2D_DESC {
                Width: GPU_SAMPLE_WIDTH,
                Height: GPU_SAMPLE_HEIGHT,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut rt = None;
            device
                .CreateTexture2D(&rt_desc, None, Some(&mut rt))
                .map_err(|_| ())?;
            let rt = rt.ok_or(())?;
            let out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                },
            };
            let mut vpov = None;
            video_device
                .CreateVideoProcessorOutputView(&rt, &enumerator, &out_desc, Some(&mut vpov))
                .map_err(|_| ())?;
            let vpov = vpov.ok_or(())?;
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..rt_desc
            };
            let mut staging = None;
            device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .map_err(|_| ())?;
            Ok(BlackSampleBackend::Vpe {
                vpov,
                rt,
                staging: staging.ok_or(())?,
                processor,
                enumerator,
                video_device,
                video_context,
                src_size,
            })
        }
    }

    fn create_nv12_grid(device: &ID3D11Device) -> std::result::Result<BlackSampleBackend, ()> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: SPARSE_NV12_GRID * 2,
            Height: SPARSE_NV12_GRID * 2,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        // SAFETY: creates a tiny 32x32 NV12 staging texture on the live capture device.
        unsafe {
            let mut staging = None;
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .map_err(|_| ())?;
            Ok(BlackSampleBackend::Nv12Grid {
                staging: staging.ok_or(())?,
            })
        }
    }

    fn ensure<'a>(
        slot: &'a mut Option<Self>,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        src_size: (u32, u32),
    ) -> std::result::Result<&'a mut Self, ()> {
        let need_recreate = match slot.as_ref() {
            None => true,
            Some(Self {
                backend: BlackSampleBackend::Vpe { src_size: prev, .. },
                ..
            }) => *prev != src_size,
            Some(Self {
                backend: BlackSampleBackend::Nv12Grid { .. },
                ..
            }) => false,
        };
        if need_recreate {
            *slot = None;
            let backend = Self::create_vpe(device, context, src_size)
                .or_else(|()| Self::create_nv12_grid(device))?;
            *slot = Some(Self {
                backend,
                pending: None,
            });
        }
        slot.as_mut().ok_or(())
    }

    unsafe fn queue_nv12_grid(
        staging: &ID3D11Texture2D,
        context: &ID3D11DeviceContext,
        gpu: &GpuFrame,
    ) -> std::result::Result<(), ()> {
        let (out_w, out_h) = (gpu.out_width, gpu.out_height);
        let (lx, ly, lw, lh) = gpu.content_rect;
        if out_w < 2 || out_h < 2 {
            return Err(());
        }
        let lx_even = (lx & !1).min(out_w - 2);
        let ly_even = (ly & !1).min(out_h - 2);
        let span_w = lw.min(out_w - lx_even);
        let span_h = lh.min(out_h - ly_even);
        if span_w < 2 || span_h < 2 {
            return Err(());
        }
        let max_dx = span_w - 2;
        let max_dy = span_h - 2;
        // SAFETY: `gpu.texture()` and `staging` are both `DXGI_FORMAT_NV12` on the capture device; all box and
        // destination offsets are even and within bounds.
        unsafe {
            for gy in 0..SPARSE_NV12_GRID {
                let sy = (ly_even + (gy * max_dy / (SPARSE_NV12_GRID - 1))) & !1;
                for gx in 0..SPARSE_NV12_GRID {
                    let sx = (lx_even + (gx * max_dx / (SPARSE_NV12_GRID - 1))) & !1;
                    let region = D3D11_BOX {
                        left: sx,
                        top: sy,
                        front: 0,
                        right: sx + 2,
                        bottom: sy + 2,
                        back: 1,
                    };
                    context.CopySubresourceRegion(
                        staging,
                        0,
                        gx * 2,
                        gy * 2,
                        0,
                        gpu.texture(),
                        0,
                        Some(&region),
                    );
                }
            }
            context.Flush();
        }
        Ok(())
    }

    /// Schedules a non-blocking tiny GPU copy of `gpu` into this sampler's staging texture.
    unsafe fn queue(
        &mut self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        gpu: &GpuFrame,
        src_w: u32,
        src_h: u32,
    ) -> bool {
        if self.pending.is_some() {
            return false;
        }
        let queued = match &self.backend {
            BlackSampleBackend::Vpe {
                vpov,
                rt,
                staging,
                processor,
                enumerator,
                video_device,
                video_context,
                ..
            } => {
                let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                // SAFETY: `gpu.texture()` belongs to the capture device; transient VPIV drops right after blit so
                // `Nv12Slot::idle_refcount` is never elevated.
                let vpe_ok = unsafe {
                    let mut vpiv = None;
                    video_device
                        .CreateVideoProcessorInputView(
                            gpu.texture(),
                            enumerator,
                            &in_desc,
                            Some(&mut vpiv),
                        )
                        .and_then(|()| {
                            let (lx, ly, lw, lh) = gpu.content_rect;
                            let src_rect = RECT {
                                left: lx as i32,
                                top: ly as i32,
                                right: (lx + lw.max(1)) as i32,
                                bottom: (ly + lh.max(1)) as i32,
                            };
                            let dst_rect = RECT {
                                left: 0,
                                top: 0,
                                right: GPU_SAMPLE_WIDTH as i32,
                                bottom: GPU_SAMPLE_HEIGHT as i32,
                            };
                            video_context.VideoProcessorSetStreamSourceRect(
                                processor,
                                0,
                                true,
                                Some(&raw const src_rect),
                            );
                            video_context.VideoProcessorSetStreamDestRect(
                                processor,
                                0,
                                true,
                                Some(&raw const dst_rect),
                            );
                            video_context.VideoProcessorSetOutputTargetRect(
                                processor,
                                true,
                                Some(&raw const dst_rect),
                            );
                            let stream = D3D11_VIDEO_PROCESSOR_STREAM {
                                Enable: true.into(),
                                pInputSurface: ManuallyDrop::new(vpiv),
                                ..Default::default()
                            };
                            let blit = video_context.VideoProcessorBlt(
                                processor,
                                vpov,
                                0,
                                std::slice::from_ref(&stream),
                            );
                            drop(ManuallyDrop::into_inner(stream.pInputSurface));
                            blit?;
                            context.CopyResource(staging, rt);
                            context.Flush();
                            Ok(())
                        })
                        .is_ok()
                };
                if vpe_ok {
                    true
                } else if let Ok(grid_backend) = Self::create_nv12_grid(device) {
                    self.backend = grid_backend;
                    if let BlackSampleBackend::Nv12Grid { staging } = &self.backend {
                        // SAFETY: newly created NV12 staging texture on the same capture device.
                        unsafe { Self::queue_nv12_grid(staging, context, gpu).is_ok() }
                    } else {
                        false
                    }
                } else {
                    false
                }
            }
            BlackSampleBackend::Nv12Grid { staging } => {
                // SAFETY: `staging` is a live 32x32 NV12 staging texture on the capture device.
                unsafe { Self::queue_nv12_grid(staging, context, gpu).is_ok() }
            }
        };
        if queued {
            self.pending = Some((src_w, src_h));
        }
        queued
    }

    /// Polls an in-flight GPU sample with `D3D11_MAP_FLAG_DO_NOT_WAIT`, classifying the tiny mapped buffer immediately.
    unsafe fn poll(&mut self, context: &ID3D11DeviceContext) -> Option<FrameClass> {
        let (src_w, src_h) = self.pending?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        match &self.backend {
            BlackSampleBackend::Vpe { staging, .. } => {
                // SAFETY: non-blocking map on our owned 64x36 BGRA staging texture under `reader` lock.
                match unsafe {
                    context.Map(
                        staging,
                        0,
                        D3D11_MAP_READ,
                        D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                        Some(&mut mapped),
                    )
                } {
                    Ok(()) => {
                        let pitch = mapped.RowPitch as usize;
                        let total = pitch * GPU_SAMPLE_HEIGHT as usize;
                        let class = if mapped.pData.is_null() {
                            FrameClass::Real
                        } else {
                            // SAFETY: `mapped.pData` is valid for `pitch * GPU_SAMPLE_HEIGHT` bytes until `Unmap`.
                            let bytes = unsafe {
                                std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total)
                            };
                            black_frame::classify_bgra_strided(
                                bytes,
                                pitch,
                                GPU_SAMPLE_WIDTH,
                                GPU_SAMPLE_HEIGHT,
                                src_w,
                                src_h,
                            )
                        };
                        // SAFETY: balances the `Map` above on the same staging texture.
                        unsafe {
                            context.Unmap(staging, 0);
                        }
                        self.pending = None;
                        Some(class)
                    }
                    Err(err) if err.code() == DXGI_ERROR_WAS_STILL_DRAWING => None,
                    Err(_) => {
                        self.pending = None;
                        None
                    }
                }
            }
            BlackSampleBackend::Nv12Grid { staging } => {
                // SAFETY: non-blocking map on our owned 32x32 NV12 staging texture under `reader` lock.
                match unsafe {
                    context.Map(
                        staging,
                        0,
                        D3D11_MAP_READ,
                        D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                        Some(&mut mapped),
                    )
                } {
                    Ok(()) => {
                        let pitch = mapped.RowPitch as usize;
                        let tex_h = (SPARSE_NV12_GRID * 2) as usize;
                        let total = (tex_h + SPARSE_NV12_GRID as usize) * pitch;
                        let class = if mapped.pData.is_null() {
                            FrameClass::Real
                        } else {
                            // SAFETY: `mapped.pData` is valid for the full NV12 Y + UV plane slice until `Unmap`.
                            let bytes = unsafe {
                                std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total)
                            };
                            black_frame::classify_nv12_blocks(
                                bytes,
                                pitch,
                                SPARSE_NV12_GRID,
                                SPARSE_NV12_GRID,
                                src_w,
                                src_h,
                            )
                        };
                        // SAFETY: balances the `Map` above on the same staging texture.
                        unsafe {
                            context.Unmap(staging, 0);
                        }
                        self.pending = None;
                        Some(class)
                    }
                    Err(err) if err.code() == DXGI_ERROR_WAS_STILL_DRAWING => None,
                    Err(_) => {
                        self.pending = None;
                        None
                    }
                }
            }
        }
    }
}

fn linear_to_srgb_cpu(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// CPU reference matching [`TONEMAP_HLSL`] for testing highlight roll-off and SDR white normalization.
#[allow(dead_code)]
pub(crate) fn tonemap_scrgb_pixel(r: f32, g: f32, b: f32, sdr_white_scrgb: f32) -> [u8; 3] {
    let inv = 1.0
        / if sdr_white_scrgb.is_finite() {
            sdr_white_scrgb.max(0.5)
        } else {
            1.0
        };
    let clean = |x: f32| {
        if x.is_nan() {
            0.0
        } else if x.is_infinite() {
            if x.is_sign_positive() {
                125.0 * inv
            } else {
                0.0
            }
        } else {
            x.clamp(0.0, 125.0) * inv
        }
    };
    let mut c = [clean(r), clean(g), clean(b)];
    let peak = c[0].max(c[1]).max(c[2]);
    const KNEE: f32 = 0.85;
    if peak > KNEE {
        let excess = peak - KNEE;
        let head = 1.0 - KNEE;
        let new_peak = KNEE + head * (excess / (head + excess));
        let scale = new_peak / peak;
        c[0] *= scale;
        c[1] *= scale;
        c[2] *= scale;
    }
    [
        (linear_to_srgb_cpu(c[0]) * 255.0).round() as u8,
        (linear_to_srgb_cpu(c[1]) * 255.0).round() as u8,
        (linear_to_srgb_cpu(c[2]) * 255.0).round() as u8,
    ]
}

/// Returns `Some(sdr_white_scrgb)` when Windows HDR (Advanced Color) is enabled for `source`'s monitor.
fn detect_hdr_for_source(source: SourceId) -> Option<f32> {
    let monitor = match source {
        SourceId::Display(handle) => HMONITOR(handle as usize as _),
        SourceId::Window(handle) => unsafe {
            MonitorFromWindow(HWND(handle as usize as _), MONITOR_DEFAULTTONEAREST)
        },
    };
    if monitor.0.is_null() {
        return None;
    }
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(monitor, (&raw mut mi).cast()) }.as_bool() {
        return None;
    }
    let monitor_len = mi
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(mi.szDevice.len());
    let monitor_name = &mi.szDevice[..monitor_len];

    let mut paths = Vec::new();
    for _ in 0..2 {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        if unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        } != ERROR_SUCCESS
        {
            return None;
        }
        paths.resize(path_count as usize, DISPLAYCONFIG_PATH_INFO::default());
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        let err = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                None,
            )
        };
        if err == ERROR_SUCCESS {
            paths.truncate(path_count as usize);
            break;
        }
        if err != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
    }

    for path in &paths {
        let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&raw mut src_name.header) } != 0 {
            continue;
        }
        let name_len = src_name
            .viewGdiDeviceName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(src_name.viewGdiDeviceName.len());
        if &src_name.viewGdiDeviceName[..name_len] != monitor_name {
            continue;
        }
        let mut color_info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                size: size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            ..Default::default()
        };
        if unsafe { DisplayConfigGetDeviceInfo(&raw mut color_info.header) } != 0 {
            return None;
        }
        // Bit 1 (0x2) in `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO` is `advancedColorEnabled`.
        let hdr_enabled = unsafe { (color_info.Anonymous.value & 0x2) != 0 };
        if !hdr_enabled {
            return None;
        }
        let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            },
            ..Default::default()
        };
        let sdr_white = if unsafe { DisplayConfigGetDeviceInfo(&raw mut white.header) } == 0
            && white.SDRWhiteLevel > 0
        {
            (white.SDRWhiteLevel as f32 / 1000.0).clamp(1.0, 6.0)
        } else {
            2.5
        };
        return Some(sdr_white);
    }
    None
}

/// The official `graphicsCaptureStaleFrameTimeoutMs` (`eJ` = 5 s in module 754712, passed to `setGoLiveSource`): how
/// long a Windows Graphics Capture source may deliver nothing before the capturer acts on it.
pub(crate) const GRAPHICS_CAPTURE_STALE: Duration = Duration::from_secs(5);

/// What a share does about a source that stopped delivering frames. The native capturer logs both, in this order of
/// words: "stale frame, asking for repaint" and "stale frame, resetting".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stale {
    /// Ask the shared window to paint again, so the compositor hands over a new frame.
    Repaint,
    /// Recreate the frame pool, as after a resize.
    Reset,
}

/// The step due after `since_fresh` without a new frame when `taken` steps have already been taken since the last
/// fresh one: a repaint after one timeout, then a reset after each further one.
pub(crate) fn stale_step(since_fresh: Duration, taken: u32) -> Option<Stale> {
    if since_fresh < GRAPHICS_CAPTURE_STALE.saturating_mul(taken.saturating_add(1)) {
        return None;
    }
    Some(if taken == 0 {
        Stale::Repaint
    } else {
        Stale::Reset
    })
}

/// Request an opening picture sooner than a keepalive on a still
/// desktop. Never retry faster than the normal interval after that.
pub(crate) fn opening_window_step(elapsed: Duration, taken: u32) -> Option<Stale> {
    if taken == 0 {
        return (elapsed >= Duration::from_millis(750)).then_some(Stale::Repaint);
    }
    let delay =
        Duration::from_secs(2).saturating_add(GRAPHICS_CAPTURE_STALE.saturating_mul(taken - 1));
    (elapsed >= delay).then_some(Stale::Reset)
}

/// Maximum single-tick increment added to [`WgcSilentTimer`] so a laptop sleep / Modern Standby jump cannot
/// instantaneously expire the 5-second opening-frame fallback window on wakeup.
pub(crate) const WGC_SILENT_MAX_STEP: Duration = Duration::from_millis(250);

/// Accumulates visible, unheld silence time before WGC delivers its first frame, capping each tick delta to
/// [`WGC_SILENT_MAX_STEP`] so system sleep never immediately triggers fallback on resume.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct WgcSilentTimer {
    elapsed: Duration,
    last_tick: Option<Instant>,
}

impl WgcSilentTimer {
    pub(crate) fn reset(&mut self) {
        self.elapsed = Duration::ZERO;
        self.last_tick = None;
    }

    pub(crate) fn advance(&mut self, now: Instant) -> Duration {
        if let Some(prev) = self.last_tick {
            let step = now.saturating_duration_since(prev).min(WGC_SILENT_MAX_STEP);
            self.elapsed = self.elapsed.saturating_add(step);
        }
        self.last_tick = Some(now);
        self.elapsed
    }
}

/// Returns `true` when a running Windows Graphics Capture session should switch to the non-WGC fallback mid-stream.
///
/// Fires only before WGC has ever delivered a frame (`!ever_delivered`), after [`GRAPHICS_CAPTURE_STALE`] (5 s) of
/// active silence while the source is alive, visible (neither minimized nor cloaked), and not held. A share that has
/// ever delivered a frame through WGC is never switched (so still pictures, paused games, secondary monitors, and
/// system sleep never downgrade healthy WGC), and non-WGC methods never switch back.
pub(crate) fn should_fallback_from_wgc(
    method: Method,
    ever_delivered: bool,
    silent_visible_elapsed: Duration,
    source_alive: bool,
    source_hidden: bool,
    held: bool,
) -> bool {
    method == Method::GraphicsCapture
        && !ever_delivered
        && source_alive
        && !source_hidden
        && !held
        && silent_visible_elapsed >= GRAPHICS_CAPTURE_STALE
}

/// Count reasons a frame could be missing. Read only on a stale source.
/// No window handles, titles or image data go into the diagnostic.
#[derive(Default)]
struct ArrivalCounts {
    callbacks: AtomicU64,
    empty: AtomicU64,
    skipped: AtomicU64,
    busy: AtomicU64,
    unavailable: AtomicU64,
    errors: AtomicU64,
    last_hresult: std::sync::atomic::AtomicI32,
}

type SharedReader = Arc<Mutex<Locked<(Reader, Option<Box<dyn FnMut(Frame) + Send>>)>>>;

struct CaptureCallbacks<'a> {
    want: Arc<dyn Fn() -> bool + Send + Sync>,
    deliver: &'a mut Option<Box<dyn FnMut(Frame) + Send>>,
    on_closed: Arc<dyn Fn() + Send + Sync>,
}

enum TrackedSource {
    Window {
        handle: u64,
        /// Owning `(pid, tid)` recorded when the share opened, so a recycled `HWND` belonging to another thread or
        /// process is treated as closed.
        identity: gdi::WindowIdentity,
    },
    Display {
        monitor: u64,
        /// `MONITORINFOEXW::szDevice` (NUL-trimmed UTF-16) recorded at capture start so a display whose `HMONITOR`
        /// changes after a mode switch is still recognized as present.
        device_name: Option<Vec<u16>>,
    },
}

pub(crate) struct Capture {
    id: u64,
    reader: Option<SharedReader>,
    adapter_luid: Option<u64>,
    adapter_vendor: Option<u32>,
    /// Dedicated encode `ID3D11Device` + dual shared `ID3D11Fence`s (`None` when falling back to same-device).
    /// Dropped strictly after `dxgi_manager` and after `reader.gpu_pipeline` releases cross-device `Nv12Slot`s.
    encode_bridge: Option<EncodeBridge>,
    /// Fast atomic guard so `clear_local_staging()` is lock-free when no local NV12 staging ring is allocated.
    local_staging_active: AtomicBool,
    /// Fast atomic guard so `poll_gpu_black_sample()` and `clear_black_sample()` are lock-free once disarmed.
    black_sample_active: AtomicBool,
    /// Owned on the worker thread and dropped before `_mf_runtime` (`MFShutdown`).
    dxgi_manager: Option<IMFDXGIDeviceManager>,
    _mf_runtime: Option<crate::mfrt::Runtime>,
    source: TrackedSource,
    hdr_capable: bool,
    closed_flag: Arc<AtomicBool>,
    /// When `closed_flag` was first observed on the worker thread, to give a closing window time to finish
    /// `DestroyWindow` before treating `Closed` as an unexpected capture failure.
    closed_since: Option<Instant>,
    dispatcher_queue: Option<DispatcherQueueController>,
    backend: Backend,
    /// `GraphicsCaptureSession::IsBorderRequired` read back after turning the border off; `None` where the session
    /// has no such property or the source is duplicated.
    border_required: Option<bool>,
    /// Keeps the capture thread out of Windows EcoQoS throttling for the lifetime of the share.
    _unthrottled: crate::throttle::Guard,
}

/// The system capture feeding a [`Capture`].
enum Backend {
    GraphicsCapture {
        pool: Direct3D11CaptureFramePool,
        session: GraphicsCaptureSession,
        item: GraphicsCaptureItem,
        arrived: Option<i64>,
        closed: Option<i64>,
        counts: Arc<ArrivalCounts>,
    },
    /// A thread acquiring desktop duplication frames until `stop` is set.
    Duplication {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    },
    /// A thread capturing a display via GDI `BitBlt` until `stop` is set.
    GdiDisplay {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    },
    /// A thread capturing a window directly via GDI `PrintWindow` / `BitBlt`.
    WindowFallback {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    },
    /// A thread duplicating the monitor a window owns, until `stop` is set or the window stops owning it.
    ExclusiveWindow {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
        ended: Arc<OnceLock<exclusive::Why>>,
    },
    /// Test-only stand-in for a WGC session on a hidden desktop (where DWM cannot open real WGC).
    #[cfg(test)]
    SimulatedWgc {
        stop: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
        refresh_fail: bool,
    },
}

/// A display duplication made before the capture starts, so a refusal can still fall back to Windows Graphics
/// Capture.
struct PreparedDuplication {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    monitor: HMONITOR,
    device_name: Option<Vec<u16>>,
    duplicator: Duplicator,
}

/// How long one duplication acquisition waits for a change before checking `stop` again.
const DUPLICATION_WAIT_MS: u32 = 100;
/// The pause between attempts to make a new duplication after one was lost.
const DUPLICATION_RETRY: Duration = Duration::from_millis(100);
/// How long a duplicated display may be missing from every adapter before the share ends.
const DUPLICATION_OUTPUT_GONE: Duration = Duration::from_secs(2);
/// How long a new duplication may stay without its first picture before the display is read once with GDI.
const DUPLICATION_FIRST_PICTURE: Duration = Duration::from_millis(300);
/// How often the display is read with GDI while duplication has still not handed over any picture.
const DUPLICATION_STILL_REFRESH: Duration = Duration::from_secs(1);

impl Capture {
    /// Starts capturing `source` with the method [`duplication::method`] picks.
    #[cfg(test)]
    pub(crate) fn start(
        source: SourceId,
        cursor: bool,
        fps: u32,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let capture = Self::prepare(source, cursor, fps, cancel, want, deliver, on_closed)?;
        capture.begin_frames()?;
        Ok(capture)
    }

    /// Set up consent, the chosen item, the frame pool and its D3D device, falling through the ordered capture
    /// methods when WGC or DXGI is refused or unavailable.
    #[cfg(test)]
    pub(crate) fn prepare(
        source: SourceId,
        cursor: bool,
        fps: u32,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let os_build = duplication::os_build();
        let wgc_supported = GraphicsCaptureSession::IsSupported().unwrap_or(false);
        let initial = duplication::method(os_build, source, wgc_supported);
        Self::prepare_chain(
            initial,
            wgc_supported,
            StartParams {
                source,
                cursor,
                fps,
                policy: CapturePolicy::from_env(),
            },
            cancel,
            want,
            deliver,
            on_closed,
        )
    }

    /// Prepares a share using `policy` (test seam for forced WGC refusal / DXGI failure).
    pub(crate) fn prepare_with_policy(
        params: StartParams,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let os_build = duplication::os_build();
        let wgc_supported = GraphicsCaptureSession::IsSupported().unwrap_or(false);
        #[cfg(test)]
        let initial = if params.policy.simulate_wgc_silent
            || params.policy.simulate_wgc_one_frame
            || params.policy.simulate_wgc_black_cursor
        {
            Method::GraphicsCapture
        } else {
            duplication::method(os_build, params.source, wgc_supported)
        };
        #[cfg(not(test))]
        let initial = duplication::method(os_build, params.source, wgc_supported);
        Self::prepare_chain(
            initial,
            wgc_supported,
            params,
            cancel,
            want,
            deliver,
            on_closed,
        )
    }

    /// Prepare the selected source starting at `method`.
    #[cfg(test)]
    fn prepare_with(
        method: Method,
        params: StartParams,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let wgc_supported = GraphicsCaptureSession::IsSupported().unwrap_or(false);
        Self::prepare_chain(
            method,
            wgc_supported,
            params,
            cancel,
            want,
            deliver,
            on_closed,
        )
    }

    fn prepare_chain(
        initial: Method,
        wgc_supported: bool,
        params: StartParams,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        // SAFETY: WinRT activation needs an initialized apartment on this thread; an already-initialized mode is
        // harmless because only the calls below decide the outcome. The process-wide MTA usage keeps the
        // multithreaded apartment (and the activation factories cached in it) alive when the last thread that
        // initialized it exits, which otherwise leaves later captures calling a freed factory.
        unsafe {
            static MTA: std::sync::OnceLock<()> = std::sync::OnceLock::new();
            MTA.get_or_init(|| {
                let _ = CoIncrementMTAUsage();
            });
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let want: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(want);
        let on_closed: Arc<dyn Fn() + Send + Sync> = Arc::new(on_closed);
        let mut deliver: Option<Box<dyn FnMut(Frame) + Send>> = Some(Box::new(deliver));
        let expected_identity = match params.source {
            SourceId::Window(handle) => {
                let current = gdi::window_identity(HWND(handle as usize as _)).ok_or_else(|| {
                    Error::unavailable(
                        "Selected window is no longer available or cannot be captured",
                    )
                })?;
                #[cfg(test)]
                let identity = params.policy.expected_window_identity.unwrap_or(current);
                #[cfg(not(test))]
                let identity = current;
                Some(identity)
            }
            SourceId::Display(_) => None,
        };
        Self::prepare_chain_with_identity(
            initial,
            wgc_supported,
            params,
            expected_identity,
            None,
            cancel,
            CaptureCallbacks {
                want,
                deliver: &mut deliver,
                on_closed,
            },
        )
    }

    fn prepare_chain_with_identity(
        initial: Method,
        wgc_supported: bool,
        params: StartParams,
        expected_identity: Option<gdi::WindowIdentity>,
        expected_device_name: Option<&[u16]>,
        cancel: &AtomicBool,
        callbacks: CaptureCallbacks<'_>,
    ) -> Result<Self> {
        let os_build = duplication::os_build();
        let chain = fallback_chain(initial, params.source, wgc_supported);
        let initial_reason = initial_fallback_reason(initial, params.source, os_build);
        run_fallback_chain(
            &chain,
            params.source,
            os_build,
            initial_reason,
            cancel,
            |method| match method {
                Method::GraphicsCapture => {
                    #[cfg(test)]
                    if params.policy.simulate_wgc_silent
                        || params.policy.simulate_wgc_one_frame
                        || params.policy.simulate_wgc_black_cursor
                    {
                        return Self::start_simulated_wgc(
                            params,
                            expected_identity,
                            Arc::clone(&callbacks.want),
                            callbacks.deliver,
                            Arc::clone(&callbacks.on_closed),
                        );
                    }
                    Self::start_graphics_capture_boxed(
                        params,
                        expected_identity,
                        CONSENT_TIMEOUT,
                        cancel,
                        Arc::clone(&callbacks.want),
                        callbacks.deliver,
                        Arc::clone(&callbacks.on_closed),
                    )
                }
                Method::Duplication => {
                    if params.policy.fail_duplication {
                        return Err(Error::unavailable(
                            "desktop duplication disabled by fallback policy",
                        ));
                    }
                    let prepared = prepare_duplication(params.source, expected_device_name)?;
                    Self::start_duplication(
                        prepared,
                        params.cursor,
                        params.fps,
                        Arc::clone(&callbacks.want),
                        callbacks.deliver,
                        Arc::clone(&callbacks.on_closed),
                    )
                }
                Method::GdiDisplay => Self::start_gdi_display(
                    params,
                    expected_device_name,
                    Arc::clone(&callbacks.want),
                    callbacks.deliver,
                    Arc::clone(&callbacks.on_closed),
                ),
                Method::WindowFallback => Self::start_window_fallback(
                    params,
                    expected_identity,
                    Arc::clone(&callbacks.want),
                    callbacks.deliver,
                    Arc::clone(&callbacks.on_closed),
                ),
                Method::ExclusiveWindow => Self::start_exclusive_window(
                    params,
                    expected_identity,
                    Arc::clone(&callbacks.want),
                    callbacks.deliver,
                ),
            },
        )
    }

    /// Unique identifier for this capture instance, tagged onto every [`GpuFrame`] it produces.
    pub(crate) fn id(&self) -> u64 {
        self.id
    }

    /// Stops frame callbacks/worker threads from delivering any further frames while leaving the D3D11 device alive
    /// so the caller can drain and drop any queued [`GpuFrame`]s before [`Self::teardown`].
    pub(crate) fn stop_delivery(&mut self) {
        match &mut self.backend {
            Backend::GraphicsCapture {
                pool,
                item,
                arrived,
                closed,
                ..
            } => {
                if let Some(token) = arrived.take() {
                    let _ = pool.RemoveFrameArrived(token);
                }
                if let Some(token) = closed.take() {
                    let _ = item.RemoveClosed(token);
                }
            }
            Backend::Duplication { stop, thread }
            | Backend::GdiDisplay { stop, thread }
            | Backend::WindowFallback { stop, thread }
            | Backend::ExclusiveWindow { stop, thread, .. } => {
                stop.store(true, Ordering::Release);
                if let Some(thread) = thread.take() {
                    let _ = thread.join();
                }
            }
            #[cfg(test)]
            Backend::SimulatedWgc { stop, thread, .. } => {
                stop.store(true, Ordering::Release);
                if let Some(thread) = thread.take() {
                    let _ = thread.join();
                }
            }
        }
        if let Some(shared) = self.reader.as_ref() {
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            let Locked((reader, _)) = &mut *guard;
            reader.stopped = true;
        }
    }

    /// Tears down the active WGC session and switches this capture in place to the non-WGC fallback chain
    /// (`Duplication -> GdiDisplay` for displays, `WindowFallback` for windows), never switching back to WGC.
    ///
    /// Callers MUST stop delivery, drain queued frames, and drop any encoder or GPU frames borrowing this capture's
    /// D3D11 manager before calling.
    pub(crate) fn replace_with_fallback(
        &mut self,
        params: StartParams,
        reason: &'static str,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<()> {
        let initial = match params.source {
            SourceId::Display(_) => Method::Duplication,
            SourceId::Window(_) => Method::WindowFallback,
        };
        let policy = CapturePolicy {
            deny_wgc: true,
            stale_wgc: false,
            #[cfg(test)]
            simulate_wgc_silent: false,
            #[cfg(test)]
            simulate_wgc_one_frame: false,
            #[cfg(test)]
            simulate_wgc_black_cursor: false,
            #[cfg(test)]
            simulate_wgc_refresh_fail: false,
            ..params.policy
        };
        let params = StartParams { policy, ..params };
        let switch = exclusive::Switch {
            to: initial,
            graphics_capture: false,
            reason,
        };
        self.replace(switch, params, cancel, want, deliver, on_closed)
    }

    /// Tears down the running capture and switches in place to the chain starting at `switch.to`. The same rules as for
    /// [`Self::replace_with_fallback`] apply before the call.
    pub(crate) fn replace(
        &mut self,
        switch: exclusive::Switch,
        params: StartParams,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<()> {
        let from_method = self.method();
        let (expected_identity, expected_device_name, resolved_source) = match &self.source {
            TrackedSource::Window { handle, identity } => {
                if !window_exists_with_identity(*handle, *identity) {
                    self.closed_flag.store(true, Ordering::Release);
                    return Err(Error::unavailable(
                        "Selected window was closed or replaced before fallback",
                    ));
                }
                (Some(*identity), None, params.source)
            }
            TrackedSource::Display {
                monitor,
                device_name,
            } => {
                let device = device_name.clone();
                let source = if let Some(active) = active_monitors() {
                    let borrowed: Vec<(u64, &[u16])> = active
                        .iter()
                        .map(|(h, name)| (*h, name.as_slice()))
                        .collect();
                    let Some(resolved) =
                        resolve_fallback_display_source(*monitor, device.as_deref(), &borrowed)
                    else {
                        self.closed_flag.store(true, Ordering::Release);
                        return Err(Error::unavailable(
                            "Selected display is no longer available",
                        ));
                    };
                    resolved
                } else {
                    params.source
                };
                (None, device, source)
            }
        };
        self.teardown();
        let params = StartParams {
            source: resolved_source,
            ..params
        };
        let want: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(want);
        let on_closed: Arc<dyn Fn() + Send + Sync> = Arc::new(on_closed);
        let mut deliver: Option<Box<dyn FnMut(Frame) + Send>> = Some(Box::new(deliver));
        let replacement = Self::prepare_chain_with_identity(
            switch.to,
            switch.graphics_capture,
            params,
            expected_identity,
            expected_device_name.as_deref(),
            cancel,
            CaptureCallbacks {
                want,
                deliver: &mut deliver,
                on_closed,
            },
        )?;
        replacement.begin_frames()?;
        tracing::info!(
            from = ?from_method,
            to = ?replacement.method(),
            source = source_label(resolved_source),
            reason = switch.reason,
            "switched screen capture method mid-stream"
        );
        *self = replacement;
        Ok(())
    }

    /// Start WGC only once the callback can accept the opening frame.
    /// DXGI duplication and GDI fallbacks start their own acquisition loops during setup.
    pub(crate) fn begin_frames(&self) -> Result<()> {
        if let Backend::GraphicsCapture { session, .. } = &self.backend {
            session.StartCapture().map_err(|e| refusal(&e))?;
        }
        Ok(())
    }

    /// The method feeding this capture.
    pub(crate) fn method(&self) -> Method {
        match self.backend {
            Backend::GraphicsCapture { .. } => Method::GraphicsCapture,
            #[cfg(test)]
            Backend::SimulatedWgc { .. } => Method::GraphicsCapture,
            Backend::Duplication { .. } => Method::Duplication,
            Backend::GdiDisplay { .. } => Method::GdiDisplay,
            Backend::WindowFallback { .. } => Method::WindowFallback,
            Backend::ExclusiveWindow { .. } => Method::ExclusiveWindow,
        }
    }

    /// Whether the shared window owns its monitor right now (never for a display).
    pub(crate) fn exclusive_gate(&self, recording: bool) -> exclusive::Gate {
        match self.source {
            TrackedSource::Window { handle, identity } => {
                exclusive::window_gate(handle, identity, recording)
            }
            TrackedSource::Display { .. } => Err(exclusive::Blocked::Gone),
        }
    }

    /// The shared window (`None` for a display).
    pub(crate) fn window(&self) -> Option<(u64, super::gdi::WindowIdentity)> {
        match self.source {
            TrackedSource::Window { handle, identity } => Some((handle, identity)),
            TrackedSource::Display { .. } => None,
        }
    }

    /// Why the duplication of the window's monitor ended by itself, once it did.
    pub(crate) fn exclusive_ended(&self) -> Option<exclusive::Why> {
        match &self.backend {
            Backend::ExclusiveWindow { ended, .. } => ended.get().copied(),
            _ => None,
        }
    }

    /// `IsBorderRequired` of the Windows Graphics Capture session after the border was turned off.
    pub(crate) fn border_required(&self) -> Option<bool> {
        self.border_required
    }

    fn start_duplication(
        prepared: PreparedDuplication,
        cursor: bool,
        fps: u32,
        want: Arc<dyn Fn() -> bool + Send + Sync>,
        deliver: &mut Option<Box<dyn FnMut(Frame) + Send>>,
        on_closed: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        let PreparedDuplication {
            device,
            context,
            monitor,
            device_name,
            duplicator,
        } = prepared;
        let dxgi: IDXGIDevice = device.cast().map_err(|e| failed("dxgi device", &e))?;
        let (adapter_luid, adapter_vendor) = adapter_identity(&dxgi);
        let reader = duplication_reader(device, context, &dxgi, deliver)?;
        let closed_flag = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let reader_for_thread = reader.clone();
            let closed = closed_flag.clone();
            let stop = stop.clone();
            let duplicator = Locked(duplicator);
            let monitor = monitor.0 as usize;
            let thread_device_name = device_name.clone();
            match std::thread::Builder::new()
                .name("screen-duplication".into())
                .spawn(move || {
                    let Locked(duplicator) = duplicator;
                    run_duplication(
                        &reader_for_thread,
                        duplicator,
                        (HMONITOR(monitor as _), thread_device_name),
                        cursor,
                        fps,
                        &*want,
                        &stop,
                        &closed,
                        &*on_closed,
                    );
                }) {
                Ok(thread) => thread,
                Err(e) => {
                    *deliver = reader.lock().unwrap_or_else(|e| e.into_inner()).0.1.take();
                    return Err(Error::unavailable(format!(
                        "Screen capture could not be started: {e}"
                    )));
                }
            }
        };
        Ok(Self {
            id: next_capture_id(),
            reader: Some(reader),
            adapter_luid,
            adapter_vendor,
            encode_bridge: None,
            local_staging_active: AtomicBool::new(false),
            black_sample_active: AtomicBool::new(false),
            dxgi_manager: None,
            _mf_runtime: None,
            source: TrackedSource::Display {
                monitor: monitor.0 as usize as u64,
                device_name,
            },
            hdr_capable: false,
            closed_flag,
            closed_since: None,
            dispatcher_queue: None,
            backend: Backend::Duplication {
                stop,
                thread: Some(thread),
            },
            border_required: None,
            _unthrottled: crate::throttle::Guard::acquire(),
        })
    }

    fn start_gdi_display(
        params: StartParams,
        expected_device_name: Option<&[u16]>,
        want: Arc<dyn Fn() -> bool + Send + Sync>,
        deliver: &mut Option<Box<dyn FnMut(Frame) + Send>>,
        on_closed: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        if params.policy.fail_gdi {
            return Err(Error::unavailable(
                "GDI display capture disabled by fallback policy",
            ));
        }
        let SourceId::Display(handle) = params.source else {
            return Err(Error::unavailable("GDI display capture requires a display"));
        };
        let initial_monitor = HMONITOR(handle as usize as _);
        let monitor = if monitor_rect_matching_device(initial_monitor, expected_device_name)
            .is_some()
        {
            initial_monitor
        } else if let Some(resolved) =
            find_monitor_by_device_name(initial_monitor, expected_device_name)
            && monitor_rect_matching_device(resolved, expected_device_name).is_some()
        {
            resolved
        } else {
            return Err(Error::unavailable("Selected display is no longer available"));
        };
        let device_name = expected_device_name
            .filter(|name| !name.is_empty())
            .map(|name| name.to_vec())
            .or_else(|| monitor_device_name(monitor));
        let deliver_fn = deliver
            .take()
            .ok_or_else(|| Error::unavailable("capture callback unavailable"))?;
        let closed_flag = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let desktop = gdi::ThreadDesktop::current();
        let thread = {
            let stop = Arc::clone(&stop);
            let closed = Arc::clone(&closed_flag);
            let config = GdiDisplayConfig {
                monitor_raw: monitor.0 as usize,
                device_name: device_name.clone(),
                cursor: params.cursor,
                fps: params.fps,
                desktop,
            };
            std::thread::Builder::new()
                .name("screen-gdi-display".into())
                .spawn(move || {
                    run_gdi_display(config, &*want, deliver_fn, &stop, &closed, &*on_closed);
                })
                .map_err(|e| {
                    Error::unavailable(format!("Screen capture could not be started: {e}"))
                })?
        };
        Ok(Self {
            id: next_capture_id(),
            reader: None,
            adapter_luid: None,
            adapter_vendor: None,
            encode_bridge: None,
            local_staging_active: AtomicBool::new(false),
            black_sample_active: AtomicBool::new(false),
            dxgi_manager: None,
            _mf_runtime: None,
            source: TrackedSource::Display {
                monitor: monitor.0 as usize as u64,
                device_name,
            },
            hdr_capable: false,
            closed_flag,
            closed_since: None,
            dispatcher_queue: None,
            backend: Backend::GdiDisplay {
                stop,
                thread: Some(thread),
            },
            border_required: None,
            _unthrottled: crate::throttle::Guard::acquire(),
        })
    }

    fn start_window_fallback(
        params: StartParams,
        expected_identity: Option<gdi::WindowIdentity>,
        want: Arc<dyn Fn() -> bool + Send + Sync>,
        deliver: &mut Option<Box<dyn FnMut(Frame) + Send>>,
        on_closed: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        let SourceId::Window(handle) = params.source else {
            return Err(Error::unavailable("window fallback requires a window"));
        };
        let identity = match expected_identity {
            Some(expected) => {
                if !window_exists_with_identity(handle, expected) {
                    return Err(Error::unavailable(
                        "Selected window is no longer available or cannot be captured",
                    ));
                }
                expected
            }
            None => gdi::window_identity(HWND(handle as usize as _)).ok_or_else(|| {
                Error::unavailable(
                    "Selected window is no longer available or cannot be captured",
                )
            })?,
        };
        if params.policy.fail_gdi {
            return Err(Error::unavailable(
                "GDI window capture disabled by fallback policy",
            ));
        }
        let deliver_fn = deliver
            .take()
            .ok_or_else(|| Error::unavailable("capture callback unavailable"))?;
        let closed_flag = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let desktop = gdi::ThreadDesktop::current();
        let thread = {
            let stop = Arc::clone(&stop);
            let closed = Arc::clone(&closed_flag);
            let config = WindowFallbackConfig {
                hwnd_raw: handle,
                identity,
                cursor: params.cursor,
                fps: params.fps,
                desktop,
            };
            std::thread::Builder::new()
                .name("screen-window-fallback".into())
                .spawn(move || {
                    run_window_fallback(config, &*want, deliver_fn, &stop, &closed, &*on_closed);
                })
                .map_err(|e| {
                    Error::unavailable(format!("Screen capture could not be started: {e}"))
                })?
        };
        Ok(Self {
            id: next_capture_id(),
            reader: None,
            adapter_luid: None,
            adapter_vendor: None,
            encode_bridge: None,
            local_staging_active: AtomicBool::new(false),
            black_sample_active: AtomicBool::new(false),
            dxgi_manager: None,
            _mf_runtime: None,
            source: TrackedSource::Window { handle, identity },
            hdr_capable: false,
            closed_flag,
            closed_since: None,
            dispatcher_queue: None,
            backend: Backend::WindowFallback {
                stop,
                thread: Some(thread),
            },
            border_required: None,
            _unthrottled: crate::throttle::Guard::acquire(),
        })
    }

    /// Duplicates the monitor `params.source` owns in exclusive fullscreen. Refuses unless the window owns it now.
    fn start_exclusive_window(
        params: StartParams,
        expected_identity: Option<gdi::WindowIdentity>,
        want: Arc<dyn Fn() -> bool + Send + Sync>,
        deliver: &mut Option<Box<dyn FnMut(Frame) + Send>>,
    ) -> Result<Self> {
        let (SourceId::Window(handle), Some(identity)) = (params.source, expected_identity) else {
            return Err(Error::unavailable(
                "exclusive fullscreen capture requires a window",
            ));
        };
        let recording = params.policy.recording;
        let owned = exclusive::window_gate(handle, identity, recording).map_err(|blocked| {
            Error::unavailable(format!("the monitor is not used: {}", blocked.label()))
        })?;
        #[cfg(test)]
        if exclusive::simulated_gate(handle).is_some() {
            let deliver = deliver
                .take()
                .ok_or_else(|| Error::unavailable("capture callback unavailable"))?;
            let desk = SimulatedMonitor { owned, deliver };
            return Self::spawn_exclusive_window(
                Locked(desk),
                owned,
                (handle, identity, recording),
                want,
                (None, None, None),
            );
        }
        if cfg!(test) || params.policy.fail_duplication {
            return Err(Error::unavailable(
                "desktop duplication disabled by fallback policy",
            ));
        }
        let PreparedDuplication {
            device,
            context,
            duplicator,
            ..
        } = prepare_duplication(SourceId::Display(owned.monitor as u64), None)?;
        if duplicator.origin != (owned.rect.left, owned.rect.top) {
            return Err(Error::unavailable("the display is changing its mode"));
        }
        let dxgi: IDXGIDevice = device.cast().map_err(|e| failed("dxgi device", &e))?;
        let (adapter_luid, adapter_vendor) = adapter_identity(&dxgi);
        let reader = duplication_reader(device, context, &dxgi, deliver)?;
        let desk = DuplicatedMonitor {
            reader: Arc::clone(&reader),
            duplicator,
            held: None,
            composed: None,
            cursor: params.cursor,
        };
        let started = Self::spawn_exclusive_window(
            Locked(desk),
            owned,
            (handle, identity, recording),
            want,
            (Some(Arc::clone(&reader)), adapter_luid, adapter_vendor),
        );
        if started.is_err() {
            *deliver = reader.lock().unwrap_or_else(|e| e.into_inner()).0.1.take();
        }
        started
    }

    fn spawn_exclusive_window(
        desk: Locked<impl exclusive::Desk + 'static>,
        owned: exclusive::Owned,
        (handle, identity, recording): (u64, gdi::WindowIdentity, bool),
        want: Arc<dyn Fn() -> bool + Send + Sync>,
        (reader, adapter_luid, adapter_vendor): (Option<SharedReader>, Option<u64>, Option<u32>),
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let ended = Arc::new(OnceLock::new());
        let desktop = gdi::ThreadDesktop::current();
        let thread = {
            let stop = Arc::clone(&stop);
            let ended = Arc::clone(&ended);
            std::thread::Builder::new()
                .name("screen-exclusive".into())
                .spawn(move || {
                    let _desktop = desktop.attach();
                    let _unthrottled = crate::throttle::Guard::acquire();
                    // Moves the whole `Locked`, not just the value in it, to this thread.
                    let desk = desk;
                    let Locked(mut desk) = desk;
                    let why = exclusive::run(
                        &mut desk,
                        owned,
                        exclusive::present_clock(),
                        || exclusive::window_gate(handle, identity, recording),
                        &*want,
                        &stop,
                    );
                    // The monitor is let go before anyone hears about the end.
                    drop(desk);
                    if let Some(why) = why {
                        let _ = ended.set(why);
                    }
                })
                .map_err(|e| {
                    Error::unavailable(format!("Screen capture could not be started: {e}"))
                })?
        };
        Ok(Self {
            id: next_capture_id(),
            reader,
            adapter_luid,
            adapter_vendor,
            encode_bridge: None,
            local_staging_active: AtomicBool::new(false),
            black_sample_active: AtomicBool::new(false),
            dxgi_manager: None,
            _mf_runtime: None,
            source: TrackedSource::Window { handle, identity },
            hdr_capable: false,
            closed_flag: Arc::new(AtomicBool::new(false)),
            closed_since: None,
            dispatcher_queue: None,
            backend: Backend::ExclusiveWindow {
                stop,
                thread: Some(thread),
                ended,
            },
            border_required: None,
            _unthrottled: crate::throttle::Guard::acquire(),
        })
    }

    #[cfg(test)]
    fn start_simulated_wgc(
        params: StartParams,
        expected_identity: Option<gdi::WindowIdentity>,
        want: Arc<dyn Fn() -> bool + Send + Sync>,
        deliver: &mut Option<Box<dyn FnMut(Frame) + Send>>,
        on_closed: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        let SourceId::Window(handle) = params.source else {
            return Err(Error::unavailable("simulated WGC requires a window"));
        };
        let identity = expected_identity
            .or_else(|| gdi::window_identity(HWND(handle as usize as _)))
            .ok_or_else(|| Error::unavailable("simulated WGC window missing"))?;
        if !window_exists_with_identity(handle, identity) {
            return Err(Error::unavailable("simulated WGC window missing"));
        }
        let mut deliver_fn = deliver
            .take()
            .ok_or_else(|| Error::unavailable("capture callback unavailable"))?;
        let closed_flag = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let desktop = gdi::ThreadDesktop::current();
        let send_one = params.policy.simulate_wgc_one_frame;
        let send_black_cursor = params.policy.simulate_wgc_black_cursor;
        let thread = {
            let stop = Arc::clone(&stop);
            let closed = Arc::clone(&closed_flag);
            std::thread::Builder::new()
                .name("screen-sim-wgc".into())
                .spawn(move || {
                    let _desktop = desktop.attach();
                    let mut sent = false;
                    let mut step = 0u32;
                    while !stop.load(Ordering::Acquire) {
                        if !window_exists_with_identity(handle, identity) {
                            closed.store(true, Ordering::Release);
                            on_closed();
                            break;
                        }
                        if send_black_cursor && want() {
                            let (w, h) = (160u32, 120u32);
                            let mut data = vec![0u8; (w * h * 4) as usize];
                            for px in data.chunks_exact_mut(4) {
                                px[3] = 255;
                            }
                            // Paint a moving 16x16 cursor on solid black, mimicking WGC cursor compositing over an
                            // invisible game surface.
                            let cx = 10 + (step.wrapping_mul(11) % (w - 36));
                            let cy = 10 + (step.wrapping_mul(7) % (h - 36));
                            step = step.wrapping_add(1);
                            for y in cy..cy + 16 {
                                for x in cx..cx + 16 {
                                    let off = (y * w + x) as usize * 4;
                                    data[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
                                }
                            }
                            deliver_fn(Frame {
                                width: w,
                                height: h,
                                data,
                                at: Instant::now(),
                                hdr: false,
                                gpu: None,
                                pool: None,
                            });
                        } else if send_one && !sent && want() {
                            let (w, h) = (160u32, 120u32);
                            let mut data = vec![0u8; (w * h * 4) as usize];
                            for px in data.chunks_exact_mut(4) {
                                px.copy_from_slice(&[20, 200, 40, 255]);
                            }
                            deliver_fn(Frame {
                                width: w,
                                height: h,
                                data,
                                at: Instant::now(),
                                hdr: false,
                                gpu: None,
                                pool: None,
                            });
                            sent = true;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                })
                .map_err(|e| Error::unavailable(format!("simulated WGC spawn failed: {e}")))?
        };
        Ok(Self {
            id: next_capture_id(),
            reader: None,
            adapter_luid: None,
            adapter_vendor: None,
            encode_bridge: None,
            local_staging_active: AtomicBool::new(false),
            black_sample_active: AtomicBool::new(false),
            dxgi_manager: None,
            _mf_runtime: None,
            source: TrackedSource::Window { handle, identity },
            hdr_capable: false,
            closed_flag,
            closed_since: None,
            dispatcher_queue: None,
            backend: Backend::SimulatedWgc {
                stop,
                thread: Some(thread),
                refresh_fail: params.policy.simulate_wgc_refresh_fail,
            },
            border_required: None,
            _unthrottled: crate::throttle::Guard::acquire(),
        })
    }

    fn start_graphics_capture_with_policy(
        params: StartParams,
        consent_timeout: Duration,
        cancel: &AtomicBool,
        want: impl Fn() -> bool + Send + Sync + 'static,
        deliver: impl FnMut(Frame) + Send + 'static,
        on_closed: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        let expected_identity = match params.source {
            SourceId::Window(handle) => Some(
                gdi::window_identity(HWND(handle as usize as _)).ok_or_else(|| {
                    Error::unavailable(
                        "Selected window is no longer available or cannot be captured",
                    )
                })?,
            ),
            SourceId::Display(_) => None,
        };
        let mut boxed: Option<Box<dyn FnMut(Frame) + Send>> = Some(Box::new(deliver));
        Self::start_graphics_capture_boxed(
            params,
            expected_identity,
            consent_timeout,
            cancel,
            Arc::new(want),
            &mut boxed,
            Arc::new(on_closed),
        )
    }

    fn start_graphics_capture_boxed(
        params: StartParams,
        expected_identity: Option<gdi::WindowIdentity>,
        consent_timeout: Duration,
        cancel: &AtomicBool,
        want: Arc<dyn Fn() -> bool + Send + Sync>,
        deliver: &mut Option<Box<dyn FnMut(Frame) + Send>>,
        on_closed: Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Self> {
        let StartParams {
            source,
            cursor,
            fps,
            policy,
        } = params;
        // `GraphicsCaptureItem::Closed` is delivered via a DispatcherQueue bound to the creating thread. Creating one
        // here lets WinRT post closure notifications into this thread's message queue (pumped in `pump_events`).
        // SAFETY: plain stack options struct; a thread that already owns a DispatcherQueue returns an error ignored here.
        let dispatcher_queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            })
        }
        .ok();
        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(Error::unavailable(
                "Windows Graphics Capture is unavailable on this Windows build",
            ));
        }
        let hides_border = duplication::hides_border(duplication::border_property_present());
        // Windows 11 keeps a per-application consent; an application that never asks is denied and the Settings page
        // lists no request. Asking here shows the system prompt once.
        request_access_with_policy(cancel, hides_border, policy, consent_timeout)?;
        let item = create_item(source)?;
        let mut size = item.Size().map_err(|e| refusal(&e))?;
        if size.Width <= 0 || size.Height <= 0 {
            if let SourceId::Window(handle) = source {
                let hwnd = HWND(handle as usize as _);
                // Exclusive-fullscreen games auto-minimize on Alt-Tab and can report 0x0 until restored.
                // Seed the frame pool with the window's restored placement (or a safe fallback) so WGC starts
                // cleanly and resizes automatically once the user switches back into the window.
                let (w, h) = super::enumerate::normal_placement_size(hwnd).unwrap_or((1280, 720));
                size = SizeInt32 {
                    Width: w as i32,
                    Height: h as i32,
                };
            } else {
                return Err(Error::unavailable("the selected source has no size"));
            }
        }
        let (device, context) = create_device()?;
        let dxgi: IDXGIDevice = device.cast().map_err(|e| failed("dxgi device", &e))?;
        let (adapter_luid, adapter_vendor) = adapter_identity(&dxgi);
        // SAFETY: `dxgi` is a live DXGI device on the D3D11 device above.
        let d3d: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|inspectable| inspectable.cast())
            .map_err(|e| failed("WinRT device", &e))?;
        let mut pool_format = DirectXPixelFormat::B8G8R8A8UIntNormalized;
        let mut sdr_white_scrgb = 1.0_f32;
        let mut tonemapper = None;
        let mut hdr_capable = false;
        let mut pool = None;
        if let Some(sdr_white) = detect_hdr_for_source(source) {
            match (
                HdrTonemapper::new(&device),
                Direct3D11CaptureFramePool::CreateFreeThreaded(
                    &d3d,
                    DirectXPixelFormat::R16G16B16A16Float,
                    POOL_BUFFERS,
                    size,
                ),
            ) {
                (Ok(tm), Ok(hdr_pool)) => {
                    tracing::info!(sdr_white, "enabled HDR scRGB capture with GPU tonemapping");
                    pool_format = DirectXPixelFormat::R16G16B16A16Float;
                    sdr_white_scrgb = sdr_white;
                    tonemapper = Some(tm);
                    hdr_capable = true;
                    pool = Some(hdr_pool);
                }
                (Err(err), _) | (_, Err(err)) => {
                    tracing::warn!("HDR capture init failed, falling back to SDR BGRA: {err}");
                }
            }
        }
        let pool = match pool {
            Some(pool) => pool,
            None => Direct3D11CaptureFramePool::CreateFreeThreaded(
                &d3d,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                POOL_BUFFERS,
                size,
            )
            .map_err(|e| failed("frame pool", &e))?,
        };
        let session = pool
            .CreateCaptureSession(&item)
            .map_err(|e| failed("capture session", &e))?;
        if let Some(cursor) = cursor_capture(source, cursor) {
            let _ = session.SetIsCursorCaptureEnabled(cursor);
        }
        // Omit `SetMinUpdateInterval` at >= 60 fps so WGC delivers full VSync frames instead of quantizing 15.0 ms
        // against the 15.6 ms system timer / high-refresh VSync (which halved 60 fps captures to 31-39 fps).
        if let Some(interval) = min_update_interval_100ns(fps) {
            let _ =
                session.SetMinUpdateInterval(windows::Foundation::TimeSpan { Duration: interval });
        }
        // The official client asks for borderless access and then turns the border off (`IGraphicsCaptureSession3`);
        // a session without the property keeps the border.
        let border_required = if hides_border {
            let _ = session.SetIsBorderRequired(false);
            session.IsBorderRequired().ok()
        } else {
            None
        };
        let tracked_source = match source {
            SourceId::Window(handle) => {
                let identity = expected_identity
                    .or_else(|| gdi::window_identity(HWND(handle as usize as _)))
                    .ok_or_else(|| {
                        Error::unavailable(
                            "Selected window is no longer available or cannot be captured",
                        )
                    })?;
                TrackedSource::Window { handle, identity }
            }
            SourceId::Display(handle) => TrackedSource::Display {
                monitor: handle,
                device_name: monitor_device_name(HMONITOR(handle as usize as _)),
            },
        };
        let close_sync = CaptureCloseSync::new(&device, &context);
        let close_queue = WgcCloseQueue::start(POOL_BUFFERS as usize);
        let deliver_fn = deliver
            .take()
            .ok_or_else(|| Error::unavailable("capture callback unavailable"))?;
        let reader: SharedReader = Arc::new(Mutex::new(Locked((
            Reader {
                device,
                context,
                d3d,
                staging: None,
                nv12_staging: None,
                preview_vpe: None,
                black_sample: None,
                close_sync,
                close_queue,
                window: match source {
                    SourceId::Window(handle) => Some(HWND(handle as usize as _)),
                    SourceId::Display(_) => None,
                },
                last_size: size,
                pool_format,
                sdr_white_scrgb,
                tonemapper,
                gpu_pipeline: None,
                buffers: BufferPool::new(),
                stopped: false,
            },
            Some(deliver_fn),
        ))));
        let counts = Arc::new(ArrivalCounts::default());
        let stale_wgc = policy.stale_wgc;
        let handler = {
            let reader = reader.clone();
            let counts = Arc::clone(&counts);
            TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |pool, _| {
                // Keep WinRT's free-threaded frame-arrival thread-pool thread out of Windows EcoQoS throttling
                // while the app is unfocused (e.g. Alt-Tabbed to a game/fullscreen window during screen share).
                thread_local! {
                    static CALLBACK_UNTHROTTLED: crate::throttle::Guard = crate::throttle::Guard::acquire();
                }
                CALLBACK_UNTHROTTLED.with(|_| {});
                let Some(pool) = pool.as_ref() else {
                    return Ok(());
                };
                counts.callbacks.fetch_add(1, Ordering::Relaxed);
                let Some(mut frame) =
                    drain_latest(|| pool.TryGetNextFrame().ok().map(|f| ClosingFrame(Some(f))))
                else {
                    counts.empty.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                };
                if stale_wgc {
                    frame.close_now();
                    counts.skipped.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                if !want() {
                    counts.skipped.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                let at = Instant::now();
                let Ok(mut guard) = reader.try_lock() else {
                    counts.busy.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                };
                let Locked((reader, deliver_slot)) = &mut *guard;
                if reader.stopped {
                    return Ok(());
                }
                match read_frame(reader, pool, frame, at) {
                    Ok(Some(captured)) => {
                        if let Some(deliver) = deliver_slot.as_mut() {
                            deliver(captured);
                        }
                    }
                    Ok(None) => {
                        counts.unavailable.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(error) => {
                        counts.last_hresult.store(error.code().0, Ordering::Relaxed);
                        counts.errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
                Ok(())
            })
        };
        let arrived = match pool.FrameArrived(&handler) {
            Ok(token) => token,
            Err(e) => {
                *deliver = reader.lock().unwrap_or_else(|e| e.into_inner()).0.1.take();
                return Err(failed("frame events", &e));
            }
        };
        let closed_flag = Arc::new(AtomicBool::new(false));
        let closed_signal = closed_flag.clone();
        let closed_handler =
            TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                closed_signal.store(true, Ordering::Release);
                on_closed();
                Ok(())
            });
        let closed = match item.Closed(&closed_handler) {
            Ok(token) => token,
            Err(e) => {
                let _ = pool.RemoveFrameArrived(arrived);
                *deliver = reader.lock().unwrap_or_else(|e| e.into_inner()).0.1.take();
                return Err(failed("close events", &e));
            }
        };
        Ok(Self {
            id: next_capture_id(),
            reader: Some(reader),
            adapter_luid,
            adapter_vendor,
            encode_bridge: None,
            local_staging_active: AtomicBool::new(false),
            black_sample_active: AtomicBool::new(false),
            dxgi_manager: None,
            _mf_runtime: None,
            source: tracked_source,
            hdr_capable,
            closed_flag,
            closed_since: None,
            dispatcher_queue,
            backend: Backend::GraphicsCapture {
                pool,
                session,
                item,
                arrived: Some(arrived),
                closed: Some(closed),
                counts,
            },
            border_required,
            _unthrottled: crate::throttle::Guard::acquire(),
        })
    }
}

impl Capture {
    /// Whether this capture session initialized an HDR `R16G16B16A16Float` pool with GPU tonemapping.
    pub(crate) fn hdr_capable(&self) -> bool {
        self.hdr_capable
    }

    /// Packed DXGI `LUID` of the capture `ID3D11Device`'s adapter.
    pub(crate) fn adapter_luid(&self) -> Option<u64> {
        self.adapter_luid
    }

    /// PCI vendor ID (`0x10DE` NVIDIA, `0x1002` AMD, `0x8086` Intel) of the capture adapter.
    pub(crate) fn adapter_vendor(&self) -> Option<u32> {
        self.adapter_vendor
    }

    /// Whether zero-copy GPU encoding runs on a dedicated `ID3D11Device` isolated from WGC capture.
    pub(crate) fn uses_separate_encode_device(&self) -> bool {
        self.encode_bridge.is_some()
    }

    /// Lazily initializes an `IMFDXGIDeviceManager` bound to a dedicated hardware encode `ID3D11Device` on the same
    /// adapter LUID (falling back cleanly to the capture `ID3D11Device` at priority `0` if `ID3D11Device5` / shared
    /// NT NV12 / shared `ID3D11Fence` creation fails). Any encoder using it MUST drop before this `Capture`.
    pub(crate) fn d3d11_manager_raw(&mut self) -> Option<usize> {
        if let Some(manager) = self.dxgi_manager.as_ref() {
            return Some(manager.as_raw() as usize);
        }
        let shared = self.reader.as_ref()?;
        let runtime = crate::mfrt::Runtime::open().ok()?;
        let (capture_device, capture_context) = {
            let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            (guard.0.0.device.clone(), guard.0.0.context.clone())
        };
        let bridge = EncodeBridge::try_create(&capture_device, &capture_context, self.adapter_luid);
        let manager_device = match bridge.as_ref() {
            Some(bridge) => {
                tracing::info!(
                    adapter_luid = self.adapter_luid,
                    "using dedicated encode ID3D11Device isolated from WGC capture (shared NT NV12 + dual fences)"
                );
                bridge.encode_device.clone()
            }
            None => {
                tracing::info!(
                    adapter_luid = self.adapter_luid,
                    "falling back to shared capture/encode ID3D11Device at default GPU priority 0"
                );
                capture_device
            }
        };
        // SAFETY: `runtime` initialized Media Foundation on this thread; `manager_device` has multithread protection.
        let manager = unsafe {
            let mut reset_token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut manager).ok()?;
            let manager = manager?;
            manager.ResetDevice(&manager_device, reset_token).ok()?;
            manager
        };
        let raw = manager.as_raw() as usize;
        self.encode_bridge = bridge;
        self._mf_runtime = Some(runtime);
        self.dxgi_manager = Some(manager);
        Some(raw)
    }

    /// Switches capture delivery between zero-copy GPU `DXGI_FORMAT_NV12` (`Some((w, h))`) and CPU BGRA staging
    /// (`None`). Returns `true` when the requested mode is active.
    pub(crate) fn set_gpu_output(&self, size: Option<(u32, u32)>) -> bool {
        let Some(shared) = self.reader.as_ref() else {
            return size.is_none();
        };
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        let Locked((reader, _)) = &mut *guard;
        if reader.stopped {
            return false;
        }
        match size {
            Some((width, height)) => {
                let share = self
                    .encode_bridge
                    .as_ref()
                    .and_then(|bridge| bridge.capture_sync(&reader.context));
                if self.encode_bridge.is_some() && share.is_none() {
                    tracing::debug!("GPU NV12 capture share sync unavailable");
                    reader.gpu_pipeline = None;
                    return false;
                }
                match GpuNv12Pipeline::new_with_share(
                    &reader.device,
                    &reader.context,
                    width,
                    height,
                    share,
                ) {
                    Ok(mut pipeline) => {
                        pipeline.set_capture_id(self.id);
                        reader.gpu_pipeline = Some(pipeline);
                        reader.staging = None;
                        reader.buffers.drain();
                        true
                    }
                    Err(err) => {
                        tracing::debug!("GPU NV12 capture pipeline unavailable: {err}");
                        reader.gpu_pipeline = None;
                        false
                    }
                }
            }
            None => {
                reader.gpu_pipeline = None;
                reader.nv12_staging = None;
                reader.preview_vpe = None;
                reader.black_sample = None;
                self.local_staging_active.store(false, Ordering::Release);
                self.black_sample_active.store(false, Ordering::Release);
                true
            }
        }
    }

    /// Synchronizes `gpu` across `ready_fence` on the dedicated encode device (copying into an encode-local NV12
    /// slot for strict WDDM intra-device Video Encode engine ordering) and returns the texture to hand to
    /// `encode_d3d11_at`. Returns `None` if `gpu` belongs to a different (torn-down) [`Capture`] instance.
    pub(crate) fn prepare_encode_gpu(&mut self, gpu: &GpuFrame) -> Option<ID3D11Texture2D> {
        if !gpu_frame_belongs_to_capture(gpu.capture_id, self.id) {
            return None;
        }
        Some(if let Some(bridge) = self.encode_bridge.as_mut() {
            bridge.stage_for_encode(gpu)
        } else {
            gpu.texture().clone()
        })
    }

    /// Signals GPU completion tracking after handing `gpu` to `encode_d3d11_at` so `Nv12Slot` reuse waits on real GPU
    /// completion rather than COM refcounts alone.
    pub(crate) fn finish_encode_gpu(&mut self, gpu: &GpuFrame) {
        if !gpu_frame_belongs_to_capture(gpu.capture_id, self.id) {
            return;
        }
        if let Some(bridge) = self.encode_bridge.as_mut() {
            bridge.mark_encoded(&gpu.slot);
            return;
        }
        let Some(shared) = self.reader.as_ref() else {
            return;
        };
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        let Locked((reader, _)) = &mut *guard;
        if reader.stopped {
            return;
        }
        if let Some(pipeline) = reader.gpu_pipeline.as_mut() {
            // SAFETY: serialized under `reader` lock; same-device fallback mode.
            unsafe {
                pipeline.mark_same_device_encoded(&reader.device, &reader.context, &gpu.slot);
            }
        }
    }

    /// Advances release fences for any async-MFT slots whose `encode_texture` COM refcount dropped back to idle.
    pub(crate) fn poll_encode_releases(&mut self) {
        if let Some(bridge) = self.encode_bridge.as_mut() {
            bridge.poll_releases();
        }
    }

    /// Releases the tiny GPU black-frame sampler once a real picture has been observed (zero cost afterward).
    pub(crate) fn clear_black_sample(&self) {
        if !self.black_sample_active.load(Ordering::Acquire) {
            return;
        }
        let Some(shared) = self.reader.as_ref() else {
            self.black_sample_active.store(false, Ordering::Release);
            return;
        };
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.0.black_sample = None;
        self.black_sample_active.store(false, Ordering::Release);
    }

    /// Schedules a tiny (`<= 9 KiB`) non-blocking GPU sample of `gpu` for black/cursor-only detection.
    pub(crate) fn queue_gpu_black_sample(&self, gpu: &GpuFrame, src_w: u32, src_h: u32) -> bool {
        if !gpu_frame_belongs_to_capture(gpu.capture_id, self.id) {
            return false;
        }
        let Some(shared) = self.reader.as_ref() else {
            return false;
        };
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        let Locked((reader, _)) = &mut *guard;
        if reader.stopped {
            return false;
        }
        let Ok(sampler) = BlackSampleState::ensure(
            &mut reader.black_sample,
            &reader.device,
            &reader.context,
            (gpu.out_width, gpu.out_height),
        ) else {
            return false;
        };
        self.black_sample_active.store(true, Ordering::Release);
        // SAFETY: serialized under `reader` lock; `gpu.texture()` belongs to `reader.device`.
        unsafe { sampler.queue(&reader.device, &reader.context, gpu, src_w, src_h) }
    }

    /// Polls any in-flight GPU black-frame sample with `D3D11_MAP_FLAG_DO_NOT_WAIT`.
    pub(crate) fn poll_gpu_black_sample(&self) -> Option<FrameClass> {
        if !self.black_sample_active.load(Ordering::Acquire) {
            return None;
        }
        let shared = self.reader.as_ref()?;
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        let Locked((reader, _)) = &mut *guard;
        if reader.stopped {
            return None;
        }
        let sampler = reader.black_sample.as_mut()?;
        // SAFETY: serialized under `reader` lock; non-blocking map on owned staging texture.
        unsafe { sampler.poll(&reader.context) }
    }

    /// Launches a one-shot background probe of the window fallback chain (`PrintWindow` -> `BitBlt`, without drawing a
    /// cursor) so WGC keeps streaming without a gap while verifying whether the fallback sees a non-black picture.
    pub(crate) fn start_window_fallback_probe(
        &self,
        policy: CapturePolicy,
        stop: &Arc<AtomicBool>,
    ) -> Option<std::sync::mpsc::Receiver<ProbeOutcome>> {
        let TrackedSource::Window { handle, identity } = self.source else {
            return None;
        };
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let desktop = gdi::ThreadDesktop::current();
        let stop = Arc::clone(stop);
        let spawned = std::thread::Builder::new()
            .name("dc-media-black-probe".into())
            .spawn(move || {
                let _desktop = desktop.attach();
                let outcome = probe_window_fallback(handle, identity, policy, &stop);
                let _ = tx.try_send(outcome);
            });
        match spawned {
            Ok(_) => Some(rx),
            Err(_) => None,
        }
    }

    /// Releases the persistent 2-slot local preview NV12 staging ring when the own preview is paused or hidden.
    pub(crate) fn clear_local_staging(&self) {
        if !self.local_staging_active.load(Ordering::Acquire) {
            return;
        }
        let Some(shared) = self.reader.as_ref() else {
            self.local_staging_active.store(false, Ordering::Release);
            return;
        };
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.0.nv12_staging = None;
        self.local_staging_active.store(false, Ordering::Release);
    }

    /// Non-blocking double-buffered GPU->CPU NV12 readback for the local self-preview tile.
    ///
    /// Schedules `CopyResource` into a persistent 2-slot staging ring (before `ProcessInput` on the worker thread) and
    /// maps the previous pending slot with `D3D11_MAP_FLAG_DO_NOT_WAIT`. Returns `Ok(false)` on priming or when the GPU
    /// is still copying (`DXGI_ERROR_WAS_STILL_DRAWING`), never blocking the CPU or holding `reader` across memcpy.
    pub(crate) fn read_nv12_frame_async(&self, gpu: &GpuFrame, out: &mut Vec<u8>) -> Result<bool> {
        if !gpu_frame_belongs_to_capture(gpu.capture_id, self.id) {
            return Err(Error::unavailable("stale GPU frame from previous capture"));
        }
        let Some(shared) = self.reader.as_ref() else {
            return Err(Error::unavailable("GPU NV12 reader unavailable"));
        };
        let (width, height) = (gpu.out_width, gpu.out_height);
        let packed_len = Layout::Nv12
            .len(width, height)
            .ok_or_else(|| Error::invalid("invalid NV12 dimensions"))?;
        let mapped_slot: Option<(usize, ID3D11Texture2D, D3D11_MAPPED_SUBRESOURCE)> = {
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            let Locked((reader, _)) = &mut *guard;
            if reader.stopped {
                return Err(Error::unavailable("screen capture has stopped"));
            }
            let ring =
                Nv12StagingRing::ensure(&mut reader.nv12_staging, &reader.device, width, height)?;
            self.local_staging_active.store(true, Ordering::Release);
            if let Some(write_idx) = ring.state.free_slot() {
                // SAFETY: `gpu.texture()` and `ring.slots[write_idx]` belong to `reader.device`; serialized by `reader`.
                unsafe {
                    reader
                        .context
                        .CopyResource(&ring.slots[write_idx], gpu.texture());
                    reader.context.Flush();
                }
                ring.state.mark_queued(write_idx);
            }
            if let Some(read_idx) = ring.state.ready_candidate() {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                // SAFETY: non-blocking `DO_NOT_WAIT` map on the oldest pending staging slot under `reader` lock.
                match unsafe {
                    reader.context.Map(
                        &ring.slots[read_idx],
                        0,
                        D3D11_MAP_READ,
                        D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                        Some(&mut mapped),
                    )
                } {
                    Ok(()) => Some((read_idx, ring.slots[read_idx].clone(), mapped)),
                    Err(err) if err.code() == DXGI_ERROR_WAS_STILL_DRAWING => None,
                    Err(err) => {
                        ring.state.mark_consumed(read_idx);
                        return Err(Error::failed(format!("NV12 staging map: {err}")));
                    }
                }
            } else {
                None
            }
        };
        let Some((read_idx, mapped_tex, mapped)) = mapped_slot else {
            return Ok(false);
        };
        struct UnmapNv12<'a> {
            reader: &'a SharedReader,
            tex: ID3D11Texture2D,
            slot_idx: usize,
            width: u32,
            height: u32,
        }
        impl Drop for UnmapNv12<'_> {
            fn drop(&mut self) {
                let mut guard = self.reader.lock().unwrap_or_else(|e| e.into_inner());
                let Locked((reader, _)) = &mut *guard;
                // SAFETY: balances the `Map` above on the same staging texture under `reader` lock.
                unsafe {
                    reader.context.Unmap(&self.tex, 0);
                }
                if let Some(ring) = reader.nv12_staging.as_mut()
                    && ring.width == self.width
                    && ring.height == self.height
                {
                    ring.state.mark_consumed(self.slot_idx);
                }
            }
        }
        let _unmap = UnmapNv12 {
            reader: shared,
            tex: mapped_tex,
            slot_idx: read_idx,
            width,
            height,
        };
        // SAFETY: `_unmap` keeps `mapped` valid until this function returns; `reader` lock is released during memcpy.
        let packed = unsafe { pack_mapped_nv12(&mapped, width, height, packed_len, out) };
        if !packed {
            return Err(Error::failed("NV12 staging readback layout mismatch"));
        }
        Ok(true)
    }

    /// One-shot synchronous NV12 readback used ONLY for mid-stream GPU->CPU encoder failure fallback.
    pub(crate) fn read_nv12_frame(&self, gpu: &GpuFrame, out: &mut Vec<u8>) -> Result<()> {
        if !gpu_frame_belongs_to_capture(gpu.capture_id, self.id) {
            return Err(Error::unavailable("stale GPU frame from previous capture"));
        }
        let Some(shared) = self.reader.as_ref() else {
            return Err(Error::unavailable("GPU NV12 reader unavailable"));
        };
        let guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        let Locked((reader, _)) = &*guard;
        if reader.stopped {
            return Err(Error::unavailable("screen capture has stopped"));
        }
        // SAFETY: serialized under `reader` lock; `gpu` texture belongs to `reader.device`.
        unsafe {
            read_nv12_texture(
                &reader.device,
                &reader.context,
                gpu.texture(),
                gpu.out_width,
                gpu.out_height,
                out,
            )
        }
    }

    /// Non-blocking small (`<= max_w x max_h`) RGBA preview thumbnail from a GPU NV12 frame using a persistent VPE
    /// processor + 2-slot `DO_NOT_WAIT` staging ring. Returns `None` while priming or when the GPU is still drawing.
    pub(crate) fn read_gpu_preview(
        &self,
        gpu: &GpuFrame,
        src_w: u32,
        src_h: u32,
        max_w: u32,
        max_h: u32,
    ) -> Option<Picture> {
        if !gpu_frame_belongs_to_capture(gpu.capture_id, self.id) {
            return None;
        }
        let shared = self.reader.as_ref()?;
        let (pw, ph) = crate::convert::fit_size(src_w, src_h, max_w, max_h);
        let vpe_step: std::result::Result<
            Option<(usize, ID3D11Texture2D, D3D11_MAPPED_SUBRESOURCE)>,
            (),
        > = {
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            let Locked((reader, _)) = &mut *guard;
            if reader.stopped {
                return None;
            }
            PreviewVpeState::ensure(
                &mut reader.preview_vpe,
                &reader.device,
                &reader.context,
                (gpu.out_width, gpu.out_height),
                (pw, ph),
            )
            .and_then(|vpe| {
                // SAFETY: serialized under `reader` lock; `gpu.texture()` belongs to `reader.device`.
                unsafe {
                    vpe.queue_blit(&reader.context, gpu)?;
                    let Some(read_idx) = vpe.state.ready_candidate() else {
                        return Ok(None);
                    };
                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    match reader.context.Map(
                        &vpe.staging[read_idx],
                        0,
                        D3D11_MAP_READ,
                        D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32,
                        Some(&mut mapped),
                    ) {
                        Ok(()) => Ok(Some((read_idx, vpe.staging[read_idx].clone(), mapped))),
                        Err(err) if err.code() == DXGI_ERROR_WAS_STILL_DRAWING => Ok(None),
                        Err(_) => {
                            vpe.state.mark_consumed(read_idx);
                            Err(())
                        }
                    }
                }
            })
        };
        match vpe_step {
            Ok(Some((read_idx, mapped_tex, mapped))) => {
                struct UnmapPreview<'a> {
                    reader: &'a SharedReader,
                    tex: ID3D11Texture2D,
                    slot_idx: usize,
                    src_size: (u32, u32),
                    dst_size: (u32, u32),
                }
                impl Drop for UnmapPreview<'_> {
                    fn drop(&mut self) {
                        let mut guard = self.reader.lock().unwrap_or_else(|e| e.into_inner());
                        let Locked((reader, _)) = &mut *guard;
                        // SAFETY: balances the `Map` above on the same staging texture under `reader` lock.
                        unsafe {
                            reader.context.Unmap(&self.tex, 0);
                        }
                        if let Some(vpe) = reader.preview_vpe.as_mut()
                            && vpe.src_size == self.src_size
                            && vpe.dst_size == self.dst_size
                        {
                            vpe.state.mark_consumed(self.slot_idx);
                        }
                    }
                }
                let _unmap = UnmapPreview {
                    reader: shared,
                    tex: mapped_tex,
                    slot_idx: read_idx,
                    src_size: (gpu.out_width, gpu.out_height),
                    dst_size: (pw, ph),
                };
                // SAFETY: `_unmap` holds the mapping open while `reader` lock is released for row swizzle.
                unsafe { swizzle_mapped_bgra(&mapped, pw, ph) }
            }
            Ok(None) => None,
            Err(()) => {
                // Non-blocking fallback when fixed-function VPE preview is unavailable on this adapter.
                let mut scratch = Vec::new();
                if self.read_nv12_frame_async(gpu, &mut scratch).ok()? {
                    nv12_preview_cpu(&scratch, gpu, pw, ph)
                } else {
                    None
                }
            }
        }
    }

    /// Drains queued WinRT DispatcherQueue messages on this capture thread so `GraphicsCaptureItem::Closed` fires.
    pub(crate) fn pump_events(&self) {
        if self.dispatcher_queue.is_none() {
            return;
        }
        let mut msg = MSG::default();
        for _ in 0..64 {
            // SAFETY: `msg` is stack-allocated and owned by this loop; dispatches only this thread's queued messages.
            let has = unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE) }.as_bool();
            if !has {
                break;
            }
            if msg.message == WM_QUIT {
                break;
            }
            // SAFETY: `msg` came from `PeekMessageW` on this thread.
            unsafe {
                let _ = TranslateMessage(&raw const msg);
                let _ = DispatchMessageW(&raw const msg);
            }
        }
    }

    fn window_handle(&self) -> Option<u64> {
        match self.source {
            TrackedSource::Window { handle, .. } => Some(handle),
            TrackedSource::Display { .. } => None,
        }
    }

    /// Whether the capture session and underlying window are still active for refresh checks.
    pub(crate) fn is_source_alive(&self) -> bool {
        if self.closed_flag.load(Ordering::Acquire) {
            return false;
        }
        if let TrackedSource::Window { handle, identity } = self.source {
            return window_exists_with_identity(handle, identity);
        }
        true
    }

    /// Whether a captured window is currently minimized or DWM-cloaked (always `false` for displays).
    pub(crate) fn is_source_hidden(&self) -> bool {
        self.window_handle()
            .is_some_and(|handle| is_window_minimized_or_cloaked(HWND(handle as usize as _)))
    }

    /// Classifies whether capture is still running, waiting out teardown, closed normally, or ended unexpectedly
    /// while the shared window or display still exists.
    pub(crate) fn source_state(&mut self, stop_requested: bool) -> SourceState {
        let closed_event = self.closed_flag.load(Ordering::Acquire);
        let policy = match (&self.source, &self.backend) {
            (TrackedSource::Window { .. }, _) => ClosePolicy {
                close_confirms_gone: false,
                poll_source_while_open: true,
            },
            (TrackedSource::Display { .. }, Backend::GraphicsCapture { .. }) => ClosePolicy {
                close_confirms_gone: false,
                poll_source_while_open: false,
            },
            (TrackedSource::Display { .. }, Backend::Duplication { .. })
            | (TrackedSource::Display { .. }, Backend::GdiDisplay { .. })
            | (TrackedSource::Display { .. }, Backend::WindowFallback { .. })
            | (TrackedSource::Display { .. }, Backend::ExclusiveWindow { .. }) => ClosePolicy {
                close_confirms_gone: true,
                poll_source_while_open: false,
            },
            #[cfg(test)]
            (TrackedSource::Display { .. }, Backend::SimulatedWgc { .. }) => ClosePolicy {
                close_confirms_gone: false,
                poll_source_while_open: false,
            },
        };
        if stop_requested {
            return classify_source_state(true, closed_event, false, policy, None);
        }
        let closed_elapsed = if closed_event {
            let since = *self.closed_since.get_or_insert_with(Instant::now);
            Some(since.elapsed())
        } else {
            None
        };
        let source_exists = match (&self.source, policy.close_confirms_gone, closed_event) {
            (TrackedSource::Window { handle, identity }, _, _) => {
                window_exists_with_identity(*handle, *identity)
            }
            (
                TrackedSource::Display {
                    monitor,
                    device_name,
                },
                false,
                true,
            ) => display_handle_exists(*monitor, device_name.as_deref()),
            (TrackedSource::Display { .. }, _, _) => true,
        };
        classify_source_state(false, closed_event, source_exists, policy, closed_elapsed)
    }

    /// Acts on a stale source (see [`stale_step`]). Returns `false` if the captured source is no longer alive.
    pub(crate) fn refresh(&self, step: Stale) -> bool {
        if !self.is_source_alive() {
            return false;
        }
        if let Backend::GraphicsCapture { counts, .. } = &self.backend {
            let hidden = self
                .window_handle()
                .is_some_and(|h| is_window_minimized_or_cloaked(HWND(h as usize as _)));
            tracing::debug!(
                callbacks = counts.callbacks.load(Ordering::Relaxed),
                empty = counts.empty.load(Ordering::Relaxed),
                skipped = counts.skipped.load(Ordering::Relaxed),
                busy = counts.busy.load(Ordering::Relaxed),
                unavailable = counts.unavailable.load(Ordering::Relaxed),
                errors = counts.errors.load(Ordering::Relaxed),
                last_hresult = counts.last_hresult.load(Ordering::Relaxed),
                hidden,
                "WGC frame delivery totals"
            );
            // A minimized or cloaked window cannot yield a live picture.
            // Keep the original capture item and let Windows resume it.
            if hidden {
                return true;
            }
        }
        match step {
            Stale::Repaint => {
                // A display has nothing to repaint: a still desktop is simply still.
                let Some(handle) = self.window_handle() else {
                    return true;
                };
                // SAFETY: a stale handle makes the call fail; nothing is read back.
                unsafe {
                    let _ = windows::Win32::Graphics::Gdi::RedrawWindow(
                        Some(HWND(handle as usize as _)),
                        None,
                        None,
                        windows::Win32::Graphics::Gdi::RDW_INVALIDATE
                            | windows::Win32::Graphics::Gdi::RDW_FRAME
                            | windows::Win32::Graphics::Gdi::RDW_ALLCHILDREN,
                    );
                }
                self.is_source_alive()
            }
            Stale::Reset => {
                #[cfg(test)]
                if let Backend::SimulatedWgc {
                    refresh_fail: true, ..
                } = &self.backend
                {
                    return false;
                }
                let Backend::GraphicsCapture { pool, item, .. } = &self.backend else {
                    // A lost duplication is made again by its own thread.
                    return self.is_source_alive();
                };
                let Ok(size) = item.Size() else {
                    return self.is_source_alive();
                };
                if size.Width <= 0 || size.Height <= 0 {
                    return self.is_source_alive();
                }
                let Some(shared) = self.reader.as_ref() else {
                    return self.is_source_alive();
                };
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                let Locked((reader, _)) = &mut *guard;
                reader.close_queue.flush_sync(CLOSE_FLUSH_TIMEOUT);
                if let Some(pipeline) = reader.gpu_pipeline.as_mut() {
                    pipeline.clear_input_views();
                }
                if pool
                    .Recreate(&reader.d3d, reader.pool_format, POOL_BUFFERS, size)
                    .is_ok()
                {
                    reader.last_size = size;
                    true
                } else {
                    self.window_handle().is_none() && self.is_source_alive()
                }
            }
        }
    }
}

/// Checks whether a Win32 window handle still exists. Stays `true` while the window is minimized.
#[cfg(test)]
pub(crate) fn window_handle_exists(handle: u64) -> bool {
    if handle == 0 {
        return false;
    }
    // SAFETY: `IsWindow` validates the HWND without dereferencing user memory.
    unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(handle as usize as _))).as_bool() }
}

/// Checks whether `handle` still refers to a live window owned by the same `(pid, tid)` recorded at capture start.
pub(crate) fn window_exists_with_identity(handle: u64, expected: gdi::WindowIdentity) -> bool {
    if handle == 0 {
        return false;
    }
    let hwnd = HWND(handle as usize as _);
    gdi::window_matches_identity(gdi::window_identity(hwnd), expected)
}

/// Checks whether a display is still among the active monitors. When the display's GDI device name (`\\.\DISPLAY1`)
/// was recorded at capture start, matches by device name so a mode switch that replaces `HMONITOR` does not make a
/// live display look gone.
pub(crate) fn display_is_present(
    original_handle: u64,
    original_device: Option<&[u16]>,
    active: &[(u64, &[u16])],
) -> bool {
    match original_device.filter(|name| !name.is_empty()) {
        Some(expected) => active.iter().any(|(_, name)| *name == expected),
        None => active.iter().any(|(handle, _)| *handle == original_handle),
    }
}

fn monitor_device_name(monitor: HMONITOR) -> Option<Vec<u16>> {
    if monitor.0.is_null() {
        return None;
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a sized `MONITORINFOEXW` whose first member is `MONITORINFO`.
    if !unsafe { GetMonitorInfoW(monitor, &mut info as *mut _ as *mut MONITORINFO) }.as_bool() {
        return None;
    }
    let name = duplication::utf16_zstr(&info.szDevice);
    (!name.is_empty()).then(|| name.to_vec())
}

fn active_monitors() -> Option<Vec<(u64, Vec<u16>)>> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: `data` points to the `Vec<HMONITOR>` alive for the duration of `EnumDisplayMonitors`.
        let list = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
        list.push(monitor);
        BOOL(1)
    }
    let mut monitors: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback pushes only into `monitors`.
    let ok = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut monitors as *mut _ as isize),
        )
    };
    if !ok.as_bool() {
        return None;
    }
    let out = monitors
        .into_iter()
        .map(|monitor| {
            let name = monitor_device_name(monitor).unwrap_or_default();
            (monitor.0 as usize as u64, name)
        })
        .collect();
    Some(out)
}

fn display_handle_exists(handle: u64, device_name: Option<&[u16]>) -> bool {
    if handle == 0 {
        return false;
    }
    if let Some(active) = active_monitors() {
        let borrowed: Vec<(u64, &[u16])> = active
            .iter()
            .map(|(h, name)| (*h, name.as_slice()))
            .collect();
        return display_is_present(handle, device_name, &borrowed);
    }
    monitor_device_name(HMONITOR(handle as usize as _)).is_some()
}

impl Capture {
    fn teardown(&mut self) {
        self.stop_delivery();
        // Release any deferred WGC frames and cached input views on frame-pool textures before closing session/pool.
        if let Some(shared) = self.reader.as_ref() {
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            let Locked((reader, _)) = &mut *guard;
            reader.stopped = true;
            reader.close_queue.flush_sync(CLOSE_FLUSH_TIMEOUT);
            if let Some(pipeline) = reader.gpu_pipeline.as_mut() {
                pipeline.clear_input_views();
            }
        }
        if let Backend::GraphicsCapture { pool, session, .. } = &self.backend {
            let _ = session.Close();
            let _ = pool.Close();
        }
        if let Some(shared) = self.reader.as_ref() {
            let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
            let Locked((reader, _)) = &mut *guard;
            reader.stopped = true;
            // SAFETY: `self.reader` serializes all immediate-context access and the session/pool are already closed.
            unsafe {
                reader.context.ClearState();
            }
            reader.nv12_staging = None;
            reader.preview_vpe = None;
            reader.black_sample = None;
            self.local_staging_active.store(false, Ordering::Release);
            self.black_sample_active.store(false, Ordering::Release);
            reader.gpu_pipeline = None;
            reader.staging = None;
            reader.tonemapper = None;
            reader.buffers.clear();
            // Release `IMFDXGIDeviceManager` before flushing/trimming the encode and capture D3D11 devices and before
            // `_mf_runtime` calls `MFShutdown`.
            self.dxgi_manager = None;
            if let Some(mut bridge) = self.encode_bridge.take() {
                bridge.trim();
            }
            // SAFETY: flushes deferred resource destruction and asks DXGI to release driver staging/command pools.
            unsafe {
                reader.context.Flush();
                if let Ok(dxgi) = reader.device.cast::<IDXGIDevice3>() {
                    dxgi.Trim();
                }
            }
            let _ = reader.d3d.Close();
        } else {
            self.dxgi_manager = None;
            if let Some(mut bridge) = self.encode_bridge.take() {
                bridge.trim();
            }
        }
        self._mf_runtime = None;
        if let Some(queue) = self.dispatcher_queue.take() {
            let _ = queue.ShutdownQueueAsync();
            let mut msg = MSG::default();
            for _ in 0..16 {
                // SAFETY: draining final dispatcher messages on shutdown.
                if !unsafe { PeekMessageW(&raw mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                    break;
                }
                if msg.message != WM_QUIT {
                    // SAFETY: `msg` came from `PeekMessageW` on this thread.
                    unsafe {
                        let _ = TranslateMessage(&raw const msg);
                        let _ = DispatchMessageW(&raw const msg);
                    }
                }
            }
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// What the session is told about the pointer, `None` to leave its default (captured). A window's capture never turns
/// cursor capture off: on some Windows builds and drivers that makes the system pointer vanish over the captured
/// window, a fullscreen game most of all, for as long as the capture runs. Its pictures then show the pointer where
/// the window shows it. A display follows `wanted`.
pub(crate) fn cursor_capture(source: SourceId, wanted: bool) -> Option<bool> {
    match source {
        SourceId::Window(_) => None,
        SourceId::Display(_) => Some(wanted),
    }
}

fn create_item(source: SourceId) -> Result<GraphicsCaptureItem> {
    let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
        .map_err(|e| failed("capture interop", &e))?;
    // SAFETY: the handle is only used for this call; a stale one makes it fail.
    unsafe {
        match source {
            SourceId::Display(handle) => interop
                .CreateForMonitor::<GraphicsCaptureItem>(HMONITOR(handle as usize as _))
                .map_err(|e| {
                    if e.code().0 as u32 == ACCESS_DENIED {
                        Error::WindowsCaptureDenied
                    } else {
                        Error::unavailable("Selected display is no longer available")
                    }
                }),
            SourceId::Window(handle) => interop
                .CreateForWindow::<GraphicsCaptureItem>(HWND(handle as usize as _))
                .map_err(|e| {
                    if e.code().0 as u32 == ACCESS_DENIED {
                        Error::WindowsCaptureDenied
                    } else {
                        Error::unavailable(
                            "Selected window is no longer available or cannot be captured",
                        )
                    }
                }),
        }
    }
}

fn adapter_identity(dxgi: &IDXGIDevice) -> (Option<u64>, Option<u32>) {
    // SAFETY: read-only DXGI adapter descriptor query on a live device.
    unsafe {
        dxgi.GetAdapter()
            .and_then(|adapter| adapter.GetDesc())
            .map(|desc| (Some(pack_luid(desc.AdapterLuid)), Some(desc.VendorId)))
            .unwrap_or((None, None))
    }
}

fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    create_device_on(None)
}

/// Creates the capture device on `adapter`, or on the default hardware adapter.
fn create_device_on(
    adapter: Option<&IDXGIAdapter1>,
) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let adapter: Option<IDXGIAdapter> = adapter.and_then(|adapter| adapter.cast().ok());
    let adapter = adapter.as_ref();
    let try_create = |flags| {
        let mut device = None;
        let mut context = None;
        // SAFETY: the out-pointers refer to initialized locals.
        unsafe {
            D3D11CreateDevice(
                adapter,
                if adapter.is_some() {
                    D3D_DRIVER_TYPE_UNKNOWN
                } else {
                    D3D_DRIVER_TYPE_HARDWARE
                },
                HMODULE::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map(|()| (device, context))
    };
    let (device, context) =
        try_create(D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
            .or_else(|_| try_create(D3D11_CREATE_DEVICE_BGRA_SUPPORT))
            .map_err(|_| {
                Error::unavailable("The graphics driver could not start screen capture")
            })?;
    match (device, context) {
        (Some(device), Some(context)) => {
            // Enable D3D11 multithread protection so capture and async Media Foundation encoders safely share the
            // same `ID3D11Device` via `IMFDXGIDeviceManager`.
            if let Ok(mt) = context
                .cast::<ID3D11Multithread>()
                .or_else(|_| device.cast::<ID3D11Multithread>())
            {
                // SAFETY: enables the runtime critical section on a live immediate context/device.
                unsafe {
                    let _ = mt.SetMultithreadProtected(true);
                }
            }
            // Keep default DXGI GPU thread priority `0` on the WGC capture device: lowering it (e.g. `-7`) causes
            // WDDM priority inversion whenever `dwm.exe` waits on a WGC frame-pool surface being read by capture.
            Ok((device, context))
        }
        _ => Err(Error::unavailable(
            "The graphics driver could not start screen capture",
        )),
    }
}

/// Returns `true` when `bgra` is an all-zero `(B=0, G=0, R=0, A=0)` DWM DirectFlip/transition frame.
///
/// Strictly requires `A == 0` on every pixel so legitimate opaque black frames `(0, 0, 0, 255)` are never dropped.
/// Probes a sparse grid first so normal opaque frames return `false` on the first pixel.
pub(crate) fn is_transparent_black_transition(bgra: &[u8], width: u32, height: u32) -> bool {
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
            if (bgra[off] | bgra[off + 1] | bgra[off + 2] | bgra[off + 3]) != 0 {
                return false;
            }
        }
    }
    let chunks = bgra.chunks_exact(8);
    let remainder = chunks.remainder();
    for chunk in chunks {
        let word = u64::from_ne_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        if word != 0 {
            return false;
        }
    }
    remainder.iter().all(|&b| b == 0)
}

/// Checks whether a captured window is currently minimized or DWM-cloaked (e.g. virtual desktop or Alt-Tab transition).
fn is_window_minimized_or_cloaked(hwnd: HWND) -> bool {
    // SAFETY: read-only queries on a window handle that may have closed; failures return false/0.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            return true;
        }
        let mut cloaked = 0u32;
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

/// Maps the staging texture and reads its BGRA rows into a pooled host buffer.
/// Returns `Ok(None)` for all-zero transparent transition frames (`B=G=R=A=0`).
///
/// # Safety
/// The caller must guarantee that `CopySubresourceRegion` into `reader.staging` already ran under the reader lock.
unsafe fn map_staging(
    reader: &Reader,
    width: u32,
    height: u32,
    at: Instant,
    hdr: bool,
) -> windows::core::Result<Option<Frame>> {
    let Some((staging, _, _, _)) = reader.staging.as_ref() else {
        return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x8000_4005_u32 as i32,
        )));
    };
    unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        reader
            .context
            .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        let row_bytes = width as usize * 4;
        let needed = row_bytes * height as usize;
        let mut data = reader.buffers.take(needed);
        let pitch = mapped.RowPitch as usize;
        let source = mapped.pData.cast::<u8>();
        if !source.is_null() && pitch >= row_bytes {
            if pitch == row_bytes {
                data.extend_from_slice(std::slice::from_raw_parts(source, needed));
            } else {
                for row in 0..height as usize {
                    data.extend_from_slice(std::slice::from_raw_parts(
                        source.add(row * pitch),
                        row_bytes,
                    ));
                }
            }
        }
        reader.context.Unmap(staging, 0);
        if data.len() != needed {
            reader.buffers.put(data);
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x8000_4005_u32 as i32,
            )));
        }
        if is_transparent_black_transition(&data, width, height) {
            reader.buffers.put(data);
            return Ok(None);
        }
        Ok(Some(Frame {
            width,
            height,
            data,
            at,
            hdr,
            gpu: None,
            pool: Some(Arc::clone(&reader.buffers)),
        }))
    }
}

/// Where a shared window's client area sits in its capture right now.
fn window_crop(window: HWND, content: (u32, u32)) -> Option<Crop> {
    let geometry = super::enumerate::client_geometry(window)?;
    client_crop(
        geometry.frame,
        geometry.client_origin,
        geometry.client_size,
        content,
    )
}

/// Copies the frame's texture (a window's client area only) to the staging texture, releases the WGC frame, and
/// reads that same picture back. Each delivered frame is the one that just arrived, stamped with its own arrival: an
/// earlier ping-pong ring handed over the previous picture, so a still source never delivered its last one and the
/// first frame after a pause went out with the stale timestamp of the frame before it.
fn read_frame(
    reader: &mut Reader,
    pool: &Direct3D11CaptureFramePool,
    mut frame: ClosingFrame,
    at: Instant,
) -> windows::core::Result<Option<Frame>> {
    if reader.window.is_some_and(is_window_minimized_or_cloaked) {
        frame.close_now();
        return Ok(None);
    }
    let raw_frame = frame.as_ref().ok_or_else(|| {
        windows::core::Error::from_hresult(windows::core::HRESULT(0x8000_4005_u32 as i32))
    })?;
    let content = raw_frame.ContentSize()?;
    if content.Width <= 0 || content.Height <= 0 {
        return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
            0x8000_4005_u32 as i32,
        )));
    }
    let resized =
        content.Width != reader.last_size.Width || content.Height != reader.last_size.Height;
    let surface = raw_frame.Surface()?;
    let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
    // SAFETY: the texture is the frame's own; CopySubresourceRegion, Map and Unmap execute sequentially under the
    // reader lock, and the WGC frame closes before any pool.Recreate or Map.
    unsafe {
        let texture: ID3D11Texture2D = access.GetInterface()?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        texture.GetDesc(&mut desc);
        let visible = (
            (content.Width as u32).min(desc.Width),
            (content.Height as u32).min(desc.Height),
        );
        let crop = reader
            .window
            .and_then(|window| window_crop(window, visible))
            .unwrap_or(Crop {
                x: 0,
                y: 0,
                width: visible.0,
                height: visible.1,
            });
        let is_hdr_frame = desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT;
        if reader.gpu_pipeline.is_some()
            && (is_hdr_frame || desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM)
        {
            if is_hdr_frame
                && reader
                    .gpu_pipeline
                    .as_ref()
                    .is_some_and(|pipeline| !pipeline.has_idle_slot(&reader.context))
            {
                drop(texture);
                drop(access);
                drop(surface);
                frame.close_now();
                if resized {
                    reader.last_size = content;
                    reader.close_queue.flush_sync(CLOSE_FLUSH_TIMEOUT);
                    if let Some(pipeline) = reader.gpu_pipeline.as_mut() {
                        pipeline.clear_input_views();
                    }
                    pool.Recreate(&reader.d3d, reader.pool_format, POOL_BUFFERS, content)?;
                }
                return Ok(None);
            }
            let gpu_source = if is_hdr_frame {
                let sdr_white_scrgb = reader.sdr_white_scrgb;
                reader.tonemapper.as_mut().and_then(|tonemapper| {
                    tonemapper
                        .tonemap_to_rt(
                            &reader.device,
                            &reader.context,
                            &texture,
                            crop,
                            sdr_white_scrgb,
                        )
                        .ok()
                        .map(|rt| {
                            (
                                rt,
                                (crop.width, crop.height),
                                Crop {
                                    x: 0,
                                    y: 0,
                                    width: crop.width,
                                    height: crop.height,
                                },
                            )
                        })
                })
            } else {
                Some((texture.clone(), (desc.Width, desc.Height), crop))
            };
            if let Some((src_tex, src_size, src_crop)) = gpu_source
                && let Some(pipeline) = reader.gpu_pipeline.as_mut()
            {
                match pipeline.convert(
                    &reader.device,
                    &reader.context,
                    &src_tex,
                    src_size,
                    src_crop,
                ) {
                    Ok(gpu_frame) => {
                        let close_wait = if let Some(ref gpu) = gpu_frame {
                            pipeline.signal_ready_for_encode(gpu);
                            let wait = reader.close_sync.signal(&reader.device, &reader.context);
                            // Single flush submits the blit, cross-device `ready_fence` signal, and WGC close marker.
                            reader.context.Flush();
                            wait
                        } else {
                            CloseWait::Immediate
                        };
                        drop(src_tex);
                        drop(texture);
                        drop(access);
                        drop(surface);
                        reader.close_queue.enqueue(frame, close_wait);
                        if resized {
                            reader.last_size = content;
                            reader.close_queue.flush_sync(CLOSE_FLUSH_TIMEOUT);
                            pipeline.clear_input_views();
                            pool.Recreate(&reader.d3d, reader.pool_format, POOL_BUFFERS, content)?;
                        }
                        return Ok(gpu_frame.map(|gpu| Frame {
                            width: crop.width,
                            height: crop.height,
                            data: Vec::new(),
                            at,
                            hdr: is_hdr_frame,
                            gpu: Some(gpu),
                            pool: None,
                        }));
                    }
                    Err(err) => {
                        tracing::warn!(
                            "GPU NV12 conversion failed ({err}); falling back to CPU readback"
                        );
                        reader.gpu_pipeline = None;
                    }
                }
            } else {
                reader.gpu_pipeline = None;
            }
        }
        let staging_format = if is_hdr_frame {
            DXGI_FORMAT_B8G8R8A8_UNORM
        } else {
            desc.Format
        };
        if reader.staging.as_ref().is_none_or(|(_, w, h, f)| {
            *w != crop.width || *h != crop.height || *f != staging_format
        }) {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: crop.width,
                Height: crop.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: staging_format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging = None;
            reader
                .device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
            reader.staging = staging.map(|tex| (tex, crop.width, crop.height, staging_format));
        }
        let Some((staging, _, _, _)) = reader.staging.as_ref() else {
            return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                0x8000_4005_u32 as i32,
            )));
        };
        if is_hdr_frame {
            let sdr_white_scrgb = reader.sdr_white_scrgb;
            let Some(tonemapper) = reader.tonemapper.as_mut() else {
                return Err(windows::core::Error::from_hresult(windows::core::HRESULT(
                    0x8000_4005_u32 as i32,
                )));
            };
            tonemapper.tonemap_to_staging(
                &reader.device,
                &reader.context,
                &texture,
                crop,
                sdr_white_scrgb,
                staging,
            )?;
        } else {
            let region = D3D11_BOX {
                left: crop.x,
                top: crop.y,
                front: 0,
                right: crop.x + crop.width,
                bottom: crop.y + crop.height,
                back: 1,
            };
            reader
                .context
                .CopySubresourceRegion(staging, 0, 0, 0, 0, &texture, 0, Some(&region));
        }
        // Submit GPU commands referencing the WGC surface, map the staging copy (which guarantees the GPU copy finished
        // reading `texture`), and then close the WGC frame before any `pool.Recreate`.
        reader.context.Flush();
        drop(texture);
        drop(access);
        drop(surface);
        let mapped = map_staging(reader, crop.width, crop.height, at, is_hdr_frame);
        frame.close_now();
        if resized {
            // The source was resized: later frames come at the new size.
            reader.last_size = content;
            reader.close_queue.flush_sync(CLOSE_FLUSH_TIMEOUT);
            if let Some(pipeline) = reader.gpu_pipeline.as_mut() {
                pipeline.clear_input_views();
            }
            pool.Recreate(&reader.d3d, reader.pool_format, POOL_BUFFERS, content)?;
        }
        mapped
    }
}

/// The reader of a duplicated display, holding the callback taken from `deliver`.
fn duplication_reader(
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dxgi: &IDXGIDevice,
    deliver: &mut Option<Box<dyn FnMut(Frame) + Send>>,
) -> Result<SharedReader> {
    // SAFETY: `dxgi` is the live DXGI device of `device`.
    let d3d: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(dxgi) }
        .and_then(|inspectable| inspectable.cast())
        .map_err(|e| failed("WinRT device", &e))?;
    let close_sync = CaptureCloseSync::new(&device, &context);
    let deliver_fn = deliver
        .take()
        .ok_or_else(|| Error::unavailable("capture callback unavailable"))?;
    Ok(Arc::new(Mutex::new(Locked((
        Reader {
            device,
            context,
            d3d,
            staging: None,
            nv12_staging: None,
            preview_vpe: None,
            black_sample: None,
            close_sync,
            close_queue: WgcCloseQueue::start(POOL_BUFFERS as usize),
            window: None,
            last_size: SizeInt32::default(),
            pool_format: DirectXPixelFormat::B8G8R8A8UIntNormalized,
            sdr_white_scrgb: 1.0,
            tonemapper: None,
            gpu_pipeline: None,
            buffers: BufferPool::new(),
            stopped: false,
        },
        Some(deliver_fn),
    )))))
}

/// The monitor a fullscreen window owns, read through desktop duplication.
struct DuplicatedMonitor {
    reader: SharedReader,
    /// The picture `duplicator` holds, dropped before it is handed back.
    held: Option<ID3D11Texture2D>,
    duplicator: Duplicator,
    composed: Option<ID3D11Texture2D>,
    cursor: bool,
}

/// How long one wait for a picture of a fullscreen window may take before the window is checked again.
const EXCLUSIVE_WAIT_MS: u32 = 10;

impl exclusive::Desk for DuplicatedMonitor {
    fn next(&mut self) -> exclusive::Next {
        self.held = None;
        match self.duplicator.acquire(EXCLUSIVE_WAIT_MS) {
            Acquired::Timeout => exclusive::Next::Nothing,
            Acquired::Lost => exclusive::Next::Lost,
            Acquired::Frame {
                texture,
                last_present_time,
            } => {
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                // SAFETY: read-only descriptor query.
                unsafe { texture.GetDesc(&mut desc) };
                self.held = Some(texture);
                exclusive::Next::Picture {
                    presented: last_present_time,
                    size: (desc.Width, desc.Height),
                }
            }
        }
    }

    fn deliver(&mut self) {
        let Some(texture) = self.held.take() else {
            return;
        };
        let at = Instant::now();
        let mut guard = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        let Locked((state, deliver_slot)) = &mut *guard;
        if state.stopped {
            return;
        }
        let origin = self.duplicator.origin;
        // SAFETY: the reader lock serializes the immediate context; `texture` is the frame `duplicator` holds, and
        // `composed` was made on `state.device` and is not bound to the pipeline.
        let read = unsafe {
            copy_desktop(state, &mut self.composed, &mut self.duplicator, texture).and_then(|()| {
                let Some(target) = self.composed.as_ref() else {
                    return Ok(None);
                };
                if self.cursor && duplication::draw_pointer(target, origin) == Pointer::Failed {
                    tracing::debug!("the pointer could not be painted onto the fullscreen window");
                }
                read_composed(state, target, at)
            })
        };
        match read {
            Ok(Some(frame)) => {
                if let Some(deliver) = deliver_slot.as_mut() {
                    deliver(frame);
                }
            }
            Ok(None) => {}
            Err(err) => tracing::debug!("fullscreen window frame dropped: {err}"),
        }
    }
}

/// Stands in for the monitor of a test window, so no test duplicates a real display.
#[cfg(test)]
struct SimulatedMonitor {
    owned: exclusive::Owned,
    deliver: Box<dyn FnMut(Frame) + Send>,
}

#[cfg(test)]
impl exclusive::Desk for SimulatedMonitor {
    fn next(&mut self) -> exclusive::Next {
        std::thread::sleep(Duration::from_millis(10));
        exclusive::Next::Picture {
            presented: exclusive::present_clock(),
            size: (self.owned.rect.width(), self.owned.rect.height()),
        }
    }

    fn deliver(&mut self) {
        let (width, height) = (self.owned.rect.width(), self.owned.rect.height());
        (self.deliver)(Frame {
            width,
            height,
            data: [40, 200, 20, 255].repeat((width * height) as usize),
            at: Instant::now(),
            hdr: false,
            gpu: None,
            pool: None,
        });
    }
}

/// Duplicates the display `source` on a device of the adapter that shows it.
fn prepare_duplication(
    source: SourceId,
    expected_device_name: Option<&[u16]>,
) -> Result<PreparedDuplication> {
    let SourceId::Display(handle) = source else {
        return Err(Error::unavailable("only a display can be duplicated"));
    };
    let monitor = HMONITOR(handle as usize as _);
    let (adapter, output, desktop, device_name) =
        duplication::find_output(monitor, expected_device_name)
            .ok_or_else(|| Error::unavailable("Selected display is no longer available"))?;
    let (device, context) = create_device_on(Some(&adapter))?;
    let duplicator = Duplicator::new(&device, &output, desktop)
        .map_err(|refused| Error::unavailable(format!("desktop duplication refused: {refused}")))?;
    Ok(PreparedDuplication {
        device,
        context,
        monitor,
        device_name,
        duplicator,
    })
}

/// Acquires duplication frames of `monitor` until `stop` is set, handing each wanted one to the reader's callback.
/// A picture that arrives while `want` says no is still copied, and goes out once `want` says yes, so the last change
/// before the desktop goes still is never lost. Below 60 fps the loop waits out the frame interval after each
/// delivered picture, as `SetMinUpdateInterval` makes Windows Graphics Capture do. A lost duplication (mode change,
/// desktop switch, secure desktop) is made again; a display missing from every adapter for
/// [`DUPLICATION_OUTPUT_GONE`] closes the capture.
///
/// Duplication reports changes, so a display where nothing moves can stay without a first picture for as long as it is
/// still. Until the first one arrives the display is read with GDI, and viewers see it instead of nothing.
#[allow(clippy::too_many_arguments)]
fn run_duplication(
    reader: &SharedReader,
    duplicator: Duplicator,
    target: (HMONITOR, Option<Vec<u16>>),
    cursor: bool,
    fps: u32,
    want: &(dyn Fn() -> bool + Send + Sync),
    stop: &AtomicBool,
    closed: &AtomicBool,
    on_closed: &(dyn Fn() + Send + Sync),
) {
    let (monitor, device_name) = target;
    let _unthrottled = crate::throttle::Guard::acquire();
    let pace = min_update_interval_100ns(fps)
        .map(|interval| Duration::from_nanos(interval.unsigned_abs() * 100));
    let mut duplicator = Some(duplicator);
    let mut composed: Option<ID3D11Texture2D> = None;
    let mut unsent: Option<Instant> = None;
    let mut missing_since: Option<Instant> = None;
    let mut still_due = Some(Instant::now() + DUPLICATION_FIRST_PICTURE);
    while !stop.load(Ordering::Acquire) {
        let Some(active) = duplicator.as_mut() else {
            std::thread::sleep(DUPLICATION_RETRY);
            let Some((_, output, desktop, _)) =
                duplication::find_output(monitor, device_name.as_deref())
            else {
                if missing_since.get_or_insert_with(Instant::now).elapsed()
                    >= DUPLICATION_OUTPUT_GONE
                {
                    closed.store(true, Ordering::Release);
                    on_closed();
                    break;
                }
                continue;
            };
            missing_since = None;
            let device = {
                let guard = reader.lock().unwrap_or_else(|e| e.into_inner());
                guard.0.0.device.clone()
            };
            duplicator = Duplicator::new(&device, &output, desktop).ok();
            continue;
        };
        let wait = if unsent.is_some() {
            DUPLICATION_WAIT_MS.min(10)
        } else {
            DUPLICATION_WAIT_MS
        };
        let mut acquired = match active.acquire(wait) {
            Acquired::Timeout => None,
            Acquired::Lost => {
                duplicator = None;
                continue;
            }
            Acquired::Frame { texture, .. } => {
                still_due = None;
                Some(texture)
            }
        };
        let mut still = None;
        if acquired.is_none() && unsent.is_none() {
            if still_due.is_none_or(|due| Instant::now() < due) {
                continue;
            }
            still_due = Some(Instant::now() + DUPLICATION_STILL_REFRESH);
            match gdi::capture_display_bitblt(monitor, false, &mut None) {
                Ok(picture) => still = Some(picture),
                Err(err) => {
                    tracing::debug!("the still display could not be read: {err}");
                    continue;
                }
            }
        }
        let wanted = want();
        let mut guard = reader.lock().unwrap_or_else(|e| e.into_inner());
        let Locked((state, deliver_slot)) = &mut *guard;
        if state.stopped {
            drop(acquired);
            active.release();
            break;
        }
        if let Some(texture) = acquired.take() {
            // SAFETY: the reader lock serializes the immediate context; `texture` is the frame `active` holds.
            match unsafe { copy_desktop(state, &mut composed, active, texture) } {
                Ok(()) => unsent = Some(Instant::now()),
                Err(err) => {
                    tracing::debug!("desktop duplication frame dropped: {err}");
                    continue;
                }
            }
        } else if let Some((bgra, width, height)) = still {
            // SAFETY: the reader lock serializes the immediate context; the picture is `width` x `height` BGRA.
            match unsafe { upload_still(state, &mut composed, &bgra, width, height) } {
                Ok(()) => unsent = Some(Instant::now()),
                Err(err) => {
                    tracing::debug!("the still display could not be used: {err}");
                    continue;
                }
            }
        }
        if !wanted {
            continue;
        }
        let (Some(at), Some(target)) = (unsent.take(), composed.as_ref()) else {
            continue;
        };
        // SAFETY: `target` is not bound to the pipeline and the reader lock serializes its device's context.
        if cursor && unsafe { duplication::draw_pointer(target, active.origin) } == Pointer::Failed
        {
            tracing::debug!("the pointer could not be painted onto the duplicated display");
        }
        // SAFETY: the reader lock serializes the immediate context; `target` was made on `state.device`.
        match unsafe { read_composed(state, target, at) } {
            Ok(Some(frame)) => {
                if let Some(deliver) = deliver_slot.as_mut() {
                    deliver(frame);
                }
            }
            Ok(None) => {}
            Err(err) => tracing::debug!("desktop duplication frame dropped: {err}"),
        }
        drop(guard);
        if let Some(pace) = pace {
            std::thread::sleep(pace.saturating_sub(at.elapsed()));
        }
    }
    drop(duplicator);
    drop(composed);
}

/// Copies the held desktop picture `desktop` into `composed` (made again when the size changes) and hands the
/// picture back to DXGI.
///
/// # Safety
/// The caller holds the reader lock, and `desktop` is the frame `duplicator` currently holds.
unsafe fn copy_desktop(
    reader: &mut Reader,
    composed: &mut Option<ID3D11Texture2D>,
    duplicator: &mut Duplicator,
    desktop: ID3D11Texture2D,
) -> windows::core::Result<()> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: every texture belongs to `reader.device`; the caller serializes the immediate context.
    unsafe {
        desktop.GetDesc(&mut desc);
        if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM || desc.Width == 0 || desc.Height == 0 {
            drop(desktop);
            duplicator.release();
            return Err(e_fail());
        }
        let target = match fit_composed(reader, composed, desc.Width, desc.Height) {
            Ok(target) => target,
            Err(err) => {
                drop(desktop);
                duplicator.release();
                return Err(err);
            }
        };
        reader.context.CopyResource(&target, &desktop);
        reader.context.Flush();
        drop(desktop);
        duplicator.release();
        Ok(())
    }
}

/// The `composed` texture at `width` x `height`, made again when the size changed.
///
/// # Safety
/// The caller holds the reader lock, and `composed` belongs to `reader.device`.
unsafe fn fit_composed(
    reader: &mut Reader,
    composed: &mut Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
) -> windows::core::Result<ID3D11Texture2D> {
    if let Some(texture) = composed.as_ref() {
        let mut current = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: read-only descriptor query.
        unsafe { texture.GetDesc(&mut current) };
        if current.Width == width && current.Height == height {
            return Ok(texture.clone());
        }
    }
    if let Some(pipeline) = reader.gpu_pipeline.as_mut() {
        pipeline.clear_input_views();
    }
    *composed = None;
    let texture = duplication::composed_texture(&reader.device, width, height)?;
    *composed = Some(texture.clone());
    reader.last_size = SizeInt32 {
        Width: width as i32,
        Height: height as i32,
    };
    Ok(texture)
}

/// Puts a tightly packed BGRA picture of the display into `composed`.
///
/// # Safety
/// The caller holds the reader lock, and `composed` belongs to `reader.device`.
unsafe fn upload_still(
    reader: &mut Reader,
    composed: &mut Option<ID3D11Texture2D>,
    bgra: &[u8],
    width: u32,
    height: u32,
) -> windows::core::Result<()> {
    if width == 0 || height == 0 || bgra.len() < width as usize * height as usize * 4 {
        return Err(e_fail());
    }
    // SAFETY: `bgra` holds `height` rows of `width * 4` bytes, checked above; the caller serializes the context.
    unsafe {
        let target = fit_composed(reader, composed, width, height)?;
        reader
            .context
            .UpdateSubresource(&target, 0, None, bgra.as_ptr().cast(), width * 4, 0);
        reader.context.Flush();
    }
    Ok(())
}

/// Reads `composed` the way [`read_frame`] reads a Windows Graphics Capture frame: into an NV12 slot when the GPU
/// pipeline is on, otherwise into tightly packed BGRA.
///
/// # Safety
/// The caller holds the reader lock, and `composed` belongs to `reader.device`.
unsafe fn read_composed(
    reader: &mut Reader,
    composed: &ID3D11Texture2D,
    at: Instant,
) -> windows::core::Result<Option<Frame>> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: every texture belongs to `reader.device`; the caller serializes the immediate context.
    unsafe {
        composed.GetDesc(&mut desc);
        let (width, height) = (desc.Width, desc.Height);
        let crop = Crop {
            x: 0,
            y: 0,
            width,
            height,
        };
        if let Some(pipeline) = reader.gpu_pipeline.as_mut() {
            match pipeline.convert(
                &reader.device,
                &reader.context,
                composed,
                (width, height),
                crop,
            ) {
                Ok(gpu) => {
                    if let Some(gpu) = gpu.as_ref() {
                        pipeline.signal_ready_for_encode(gpu);
                    }
                    reader.context.Flush();
                    return Ok(gpu.map(|gpu| Frame {
                        width,
                        height,
                        data: Vec::new(),
                        at,
                        hdr: false,
                        gpu: Some(gpu),
                        pool: None,
                    }));
                }
                Err(err) => {
                    tracing::warn!(
                        "GPU NV12 conversion failed ({err}); falling back to CPU readback"
                    );
                    reader.gpu_pipeline = None;
                }
            }
        }
        if reader.staging.as_ref().is_none_or(|(_, w, h, f)| {
            *w != width || *h != height || *f != DXGI_FORMAT_B8G8R8A8_UNORM
        }) {
            let staging_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                MiscFlags: 0,
            };
            let mut staging = None;
            reader
                .device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))?;
            reader.staging =
                staging.map(|texture| (texture, width, height, DXGI_FORMAT_B8G8R8A8_UNORM));
        }
        let Some((staging, _, _, _)) = reader.staging.as_ref() else {
            return Err(e_fail());
        };
        reader.context.CopyResource(staging, composed);
        reader.context.Flush();
        map_staging(reader, width, height, at, false)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConsentPoll {
    Pending,
    Completed(AppCapabilityAccessStatus),
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConsentOutcome {
    Proceed,
    TimedOut,
}

fn wait_consent_operation(
    deadline: Instant,
    cancel: &AtomicBool,
    mut poll: impl FnMut() -> ConsentPoll,
) -> Result<ConsentOutcome> {
    loop {
        match poll() {
            ConsentPoll::Pending => {
                if cancel.load(Ordering::Acquire) {
                    return Err(Error::unavailable("Screen sharing was cancelled"));
                }
                let now = Instant::now();
                if now >= deadline {
                    return Ok(ConsentOutcome::TimedOut);
                }
                std::thread::sleep(CONSENT_POLL.min(deadline - now));
            }
            ConsentPoll::Completed(status)
                if status == AppCapabilityAccessStatus::DeniedByUser
                    || status == AppCapabilityAccessStatus::DeniedBySystem =>
            {
                return Err(Error::WindowsCaptureDenied);
            }
            ConsentPoll::Completed(_) | ConsentPoll::Unavailable => {
                return Ok(ConsentOutcome::Proceed);
            }
        }
    }
}

fn request_access_kind(
    kind: GraphicsCaptureAccessKind,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<ConsentOutcome> {
    let Ok(operation) = GraphicsCaptureAccess::RequestAccessAsync(kind) else {
        // Builds without the consent API report their decision through the capture item instead.
        return Ok(ConsentOutcome::Proceed);
    };
    wait_consent_operation(deadline, cancel, || {
        if operation.Status().is_ok_and(|status| status.0 == 0) {
            ConsentPoll::Pending
        } else {
            match operation.GetResults() {
                Ok(status) => ConsentPoll::Completed(status),
                Err(_) => ConsentPoll::Unavailable,
            }
        }
    })
}

/// Asks Windows for programmatic capture consent and, when `borderless`, for borderless capture, bounded by
/// `consent_timeout` total across both checks and giving up at once when `cancel` is set. Neither `Denied` nor a
/// timeout is cached statically, so toggling Windows Settings takes effect without restarting the process.
fn request_access_with_policy(
    cancel: &AtomicBool,
    borderless: bool,
    policy: CapturePolicy,
    consent_timeout: Duration,
) -> Result<()> {
    if policy.deny_wgc {
        return Err(Error::WindowsCaptureDenied);
    }
    let deadline = Instant::now() + consent_timeout;
    // Only a decision the user made is trusted: an unpackaged executable reports NotDeclaredByApp even where
    // capture is already allowed, and that decision still belongs to the capture item.
    if request_access_kind(GraphicsCaptureAccessKind::Programmatic, deadline, cancel)?
        == ConsentOutcome::TimedOut
    {
        return Ok(());
    }
    if !borderless {
        return Ok(());
    }
    // The official client waits for the borderless answer before it turns the border off; a border request still
    // pending when the session starts leaves the border on. Re-query each time (matching `Programmatic`) so
    // enabling the toggle in Windows Settings never stays stuck on a stale `Denied`.
    allow_denied_borderless(request_access_kind(
        GraphicsCaptureAccessKind::Borderless,
        deadline,
        cancel,
    ))
}

/// A refused borderless request only means that Windows keeps drawing its border; the capture itself still works.
fn allow_denied_borderless(answer: Result<ConsentOutcome>) -> Result<()> {
    match answer {
        Ok(_) | Err(Error::WindowsCaptureDenied) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Copies a cropped subresource from a BGRA D3D11 texture into a new CPU-readable staging texture, flushes the GPU
/// command queue, and drops `texture` before returning so the caller can release the DXGI desktop frame first.
///
/// # Safety
/// `texture` must belong to `device`, and `crop` must lie strictly inside `texture`'s dimensions.
unsafe fn copy_crop_to_staging(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: ID3D11Texture2D,
    crop: Crop,
) -> Result<ID3D11Texture2D> {
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: crop.width,
        Height: crop.height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging = None;
    // SAFETY: descriptor and out-pointer refer to initialized locals on `device`.
    let created = unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging)) };
    if let Err(e) = created {
        drop(texture);
        return Err(Error::unavailable(format!("staging texture failed: {e}")));
    }
    let Some(staging) = staging else {
        drop(texture);
        return Err(Error::unavailable("staging texture missing"));
    };
    let region = D3D11_BOX {
        left: crop.x,
        top: crop.y,
        front: 0,
        right: crop.x + crop.width,
        bottom: crop.y + crop.height,
        back: 1,
    };
    // SAFETY: `crop` was verified to fit within `texture`; `staging` is `crop.width x crop.height`.
    // Flush before dropping `texture` so the GPU copy is submitted prior to `ReleaseFrame`.
    unsafe {
        context.CopySubresourceRegion(&staging, 0, 0, 0, 0, &texture, 0, Some(&region));
        context.Flush();
    }
    drop(texture);
    Ok(staging)
}

/// Maps a CPU-readable BGRA staging texture and copies tightly packed rows into a `Vec<u8>`.
///
/// # Safety
/// `staging` must belong to `context`'s device and have dimensions `(width, height)` in `DXGI_FORMAT_B8G8R8A8_UNORM`.
unsafe fn read_staging_to_bgra(
    context: &ID3D11DeviceContext,
    staging: &ID3D11Texture2D,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    // SAFETY: `staging` is a valid staging texture owned by the caller on `context`'s device.
    unsafe {
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        context
            .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|e| Error::unavailable(format!("staging map failed: {e}")))?;
        let row_bytes = width as usize * 4;
        let needed = row_bytes * height as usize;
        let mut out = Vec::with_capacity(needed);
        let pitch = mapped.RowPitch as usize;
        let src = mapped.pData.cast::<u8>();
        if !src.is_null() && pitch >= row_bytes {
            if pitch == row_bytes {
                out.extend_from_slice(std::slice::from_raw_parts(src, needed));
            } else {
                for row in 0..height as usize {
                    out.extend_from_slice(std::slice::from_raw_parts(
                        src.add(row * pitch),
                        row_bytes,
                    ));
                }
            }
        }
        context.Unmap(staging, 0);
        if out.len() != needed {
            return Err(Error::unavailable("staging readback incomplete"));
        }
        Ok(out)
    }
}

/// Ordered list of capture methods tried when starting a share.
pub(crate) fn fallback_chain(
    initial: Method,
    source: SourceId,
    wgc_supported: bool,
) -> Vec<Method> {
    match source {
        SourceId::Display(_) => match initial {
            Method::GraphicsCapture => vec![
                Method::GraphicsCapture,
                Method::Duplication,
                Method::GdiDisplay,
            ],
            Method::Duplication if wgc_supported => vec![
                Method::Duplication,
                Method::GraphicsCapture,
                Method::GdiDisplay,
            ],
            Method::Duplication => vec![Method::Duplication, Method::GdiDisplay],
            Method::GdiDisplay => vec![Method::GdiDisplay],
            Method::WindowFallback | Method::ExclusiveWindow => {
                vec![Method::Duplication, Method::GdiDisplay]
            }
        },
        SourceId::Window(_) => match initial {
            Method::GraphicsCapture => vec![Method::GraphicsCapture, Method::WindowFallback],
            Method::WindowFallback | Method::Duplication | Method::GdiDisplay => {
                vec![Method::WindowFallback]
            }
            Method::ExclusiveWindow if wgc_supported => vec![
                Method::ExclusiveWindow,
                Method::GraphicsCapture,
                Method::WindowFallback,
            ],
            Method::ExclusiveWindow => vec![Method::ExclusiveWindow, Method::WindowFallback],
        },
    }
}

fn initial_fallback_reason(
    initial: Method,
    source: SourceId,
    os_build: u32,
) -> Option<&'static str> {
    match (source, initial) {
        (SourceId::Window(_), Method::WindowFallback)
            if os_build < duplication::GRAPHICS_CAPTURE_MIN_BUILD =>
        {
            Some("pre_win11_border")
        }
        (SourceId::Window(_), Method::WindowFallback) => Some("wgc_unsupported"),
        (SourceId::Display(_), Method::Duplication)
            if os_build < duplication::GRAPHICS_CAPTURE_MIN_BUILD =>
        {
            Some("pre_win11_border")
        }
        (SourceId::Display(_), Method::Duplication) => Some("wgc_unsupported"),
        _ => None,
    }
}

fn source_label(source: SourceId) -> &'static str {
    match source {
        SourceId::Display(_) => "display",
        SourceId::Window(_) => "window",
    }
}

/// Walks `chain` in order, falling through on WGC refusal or method init error, and returns
/// [`Error::WindowsCaptureDenied`] only when every method failed and WGC was refused.
pub(crate) fn run_fallback_chain<T>(
    chain: &[Method],
    source: SourceId,
    os_build: u32,
    initial_reason: Option<&'static str>,
    cancel: &AtomicBool,
    mut try_method: impl FnMut(Method) -> Result<T>,
) -> Result<T> {
    let source_kind = source_label(source);
    let mut saw_access_denied = false;
    let mut last_error: Option<Error> = None;
    let mut reason = initial_reason;
    for &method in chain {
        match try_method(method) {
            Ok(capture) => {
                tracing::info!(
                    method = ?method,
                    source = source_kind,
                    os_build,
                    reason = reason.unwrap_or("primary"),
                    "selected screen capture method"
                );
                return Ok(capture);
            }
            Err(Error::WindowsCaptureDenied) => {
                saw_access_denied = true;
                reason = Some("wgc_denied");
                tracing::info!(
                    failed_method = ?method,
                    source = source_kind,
                    reason = "wgc_denied",
                    "capture method refused; trying fallback"
                );
            }
            Err(err) => {
                if cancel.load(Ordering::Acquire) {
                    return Err(err);
                }
                let next_reason = match method {
                    Method::GraphicsCapture => "wgc_init_error",
                    Method::Duplication => "duplication_unavailable",
                    Method::GdiDisplay => "gdi_display_unavailable",
                    Method::WindowFallback => "window_fallback_unavailable",
                    Method::ExclusiveWindow => "exclusive_window_unavailable",
                };
                reason = Some(next_reason);
                tracing::info!(
                    failed_method = ?method,
                    source = source_kind,
                    reason = next_reason,
                    error = %err,
                    "capture method unavailable; trying fallback"
                );
                last_error = Some(err);
            }
        }
    }
    if saw_access_denied {
        Err(Error::WindowsCaptureDenied)
    } else {
        Err(last_error
            .unwrap_or_else(|| Error::unavailable("Screen capture could not be started")))
    }
}

/// Resolves the active `HMONITOR` handle for a display across mode switches that replace `HMONITOR` while keeping
/// `MONITORINFOEXW::szDevice` (e.g. `\\.\DISPLAY1`).
pub(crate) fn resolve_monitor_handle(
    current: u64,
    device_name: Option<&[u16]>,
    active: &[(u64, &[u16])],
) -> Option<u64> {
    match device_name.filter(|name| !name.is_empty()) {
        Some(expected) => active
            .iter()
            .find(|(_, name)| *name == expected)
            .map(|(handle, _)| *handle),
        None => active
            .iter()
            .find(|(handle, _)| *handle == current)
            .map(|(handle, _)| *handle),
    }
}

/// Resolves the replacement [`SourceId::Display`] when switching a display share from WGC to fallback after a mode
/// switch that may have replaced `HMONITOR` while keeping `device_name`.
pub(crate) fn resolve_fallback_display_source(
    original_monitor: u64,
    device_name: Option<&[u16]>,
    active: &[(u64, &[u16])],
) -> Option<SourceId> {
    resolve_monitor_handle(original_monitor, device_name, active).map(SourceId::Display)
}

/// Returns `true` when `current_name` matches `expected_name` (or when no `expected_name` was recorded).
pub(crate) fn monitor_matches_device_name(
    current_name: Option<&[u16]>,
    expected_name: Option<&[u16]>,
) -> bool {
    match expected_name.filter(|name| !name.is_empty()) {
        Some(expected) => current_name == Some(expected),
        None => true,
    }
}

/// Queries `monitor`'s physical rectangle and verifies its `MONITORINFOEXW::szDevice` matches `expected_name` in one
/// `GetMonitorInfoW` call, preventing capture from silently switching to another display if Windows reuses an
/// unplugged monitor's `HMONITOR`.
fn monitor_rect_matching_device(
    monitor: HMONITOR,
    expected_name: Option<&[u16]>,
) -> Option<gdi::ScreenRect> {
    if monitor.0.is_null() {
        return None;
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a sized `MONITORINFOEXW` whose first member is `MONITORINFO`.
    if !unsafe { GetMonitorInfoW(monitor, &mut info as *mut _ as *mut MONITORINFO) }.as_bool() {
        return None;
    }
    let rect = gdi::ScreenRect::from_rect(info.monitorInfo.rcMonitor);
    if rect.is_empty() {
        return None;
    }
    let name = duplication::utf16_zstr(&info.szDevice);
    let current_name = (!name.is_empty()).then_some(name);
    monitor_matches_device_name(current_name, expected_name).then_some(rect)
}

fn find_monitor_by_device_name(
    current: HMONITOR,
    device_name: Option<&[u16]>,
) -> Option<HMONITOR> {
    let active = active_monitors()?;
    let borrowed: Vec<(u64, &[u16])> = active
        .iter()
        .map(|(h, name)| (*h, name.as_slice()))
        .collect();
    let resolved = resolve_monitor_handle(current.0 as usize as u64, device_name, &borrowed)?;
    Some(HMONITOR(resolved as usize as _))
}

fn sleep_interruptible(waiter: &crate::throttle::Waiter, duration: Duration, stop: &AtomicBool) {
    if duration.is_zero() {
        return;
    }
    let deadline = Instant::now() + duration;
    while !stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        waiter.sleep((deadline - now).min(Duration::from_millis(10)));
    }
}

/// Backoff sleep after `consecutive_rejects` consecutive `!want()` rejections (1-based).
///
/// Keeps brief cadence early-wakes at 1-2 ms so 60 fps pacing stays tight, while a held / 0-viewer share settles to
/// 15 ms (~66 Hz) instead of polling at 1000 Hz.
pub(crate) fn not_wanted_backoff(consecutive_rejects: u32) -> Duration {
    let ms = match consecutive_rejects {
        0 | 1 => 1,
        2 => 2,
        3 => 4,
        _ => 15,
    };
    Duration::from_millis(ms)
}

struct GdiDisplayConfig {
    monitor_raw: usize,
    device_name: Option<Vec<u16>>,
    cursor: bool,
    fps: u32,
    desktop: gdi::ThreadDesktop,
}

fn run_gdi_display(
    config: GdiDisplayConfig,
    want: &(dyn Fn() -> bool + Send + Sync),
    mut deliver: Box<dyn FnMut(Frame) + Send>,
    stop: &AtomicBool,
    closed: &AtomicBool,
    on_closed: &(dyn Fn() + Send + Sync),
) {
    let _unthrottled = crate::throttle::Guard::acquire();
    let waiter = crate::throttle::Waiter::new();
    let _desktop = config.desktop.attach();
    let mut monitor = HMONITOR(config.monitor_raw as _);
    let interval = Duration::from_secs(1) / config.fps.clamp(1, 240);
    let buffers = BufferPool::new();
    let mut dib: Option<gdi::MemDib> = None;
    let mut missing_since: Option<Instant> = None;
    let mut not_wanted_streak = 0u32;
    let mut frames = 0u64;
    while !stop.load(Ordering::Acquire) {
        let rect =
            monitor_rect_matching_device(monitor, config.device_name.as_deref()).or_else(|| {
                let next = find_monitor_by_device_name(monitor, config.device_name.as_deref())?;
                let rect = monitor_rect_matching_device(next, config.device_name.as_deref())?;
                monitor = next;
                Some(rect)
            });
        let Some(rect) = rect else {
            not_wanted_streak = 0;
            if missing_since.get_or_insert_with(Instant::now).elapsed() >= DUPLICATION_OUTPUT_GONE {
                closed.store(true, Ordering::Release);
                on_closed();
                break;
            }
            sleep_interruptible(&waiter, DUPLICATION_RETRY, stop);
            continue;
        };
        missing_since = None;
        if !want() {
            not_wanted_streak = not_wanted_streak.saturating_add(1);
            sleep_interruptible(&waiter, not_wanted_backoff(not_wanted_streak), stop);
            continue;
        }
        not_wanted_streak = 0;
        let at = Instant::now();
        let needed = rect.width() as usize * rect.height() as usize * 4;
        let mut bgra = buffers.take(needed);
        match gdi::capture_display_bitblt_into(monitor, config.cursor, &mut dib, &mut bgra) {
            Ok((width, height)) => {
                frames += 1;
                deliver(Frame {
                    width,
                    height,
                    data: bgra,
                    at,
                    hdr: false,
                    gpu: None,
                    pool: Some(Arc::clone(&buffers)),
                });
            }
            Err(_) => {
                buffers.put(bgra);
            }
        }
        sleep_interruptible(&waiter, interval.saturating_sub(at.elapsed()), stop);
    }
    drop(dib);
    buffers.clear();
    tracing::info!(
        method = "gdi_display",
        gdi_frames = frames,
        "display fallback capture stopped"
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowSubMethod {
    GdiPrintWindow,
    GdiBitBlt,
}

impl WindowSubMethod {
    fn label(self) -> &'static str {
        match self {
            Self::GdiPrintWindow => "gdi_printwindow",
            Self::GdiBitBlt => "gdi_bitblt",
        }
    }
}

struct WindowFallbackConfig {
    hwnd_raw: u64,
    identity: gdi::WindowIdentity,
    cursor: bool,
    fps: u32,
    desktop: gdi::ThreadDesktop,
}

/// Chooses between a `PrintWindow` frame and a fallback `BitBlt` attempt when `PrintWindow`'s window content was
/// all-black (measured before any cursor was drawn on top).
///
/// If `PrintWindow` content is non-black it is used directly. If it is all-black, `try_bitblt` is tried and used if
/// its content is non-black; otherwise the black `PrintWindow` picture is still delivered so a window that genuinely
/// renders black (classic GDI `(0,0,0,0)` or opaque `(0,0,0,255)`) is shown as black.
fn choose_gdi_window_frame_checked(
    pw_frame: (Vec<u8>, u32, u32, bool),
    try_bitblt: impl FnOnce() -> Option<(Vec<u8>, u32, u32, bool)>,
) -> (WindowSubMethod, Vec<u8>, u32, u32, Option<Vec<u8>>) {
    let (pw_bgra, pw_w, pw_h, pw_black) = pw_frame;
    if !pw_black {
        return (WindowSubMethod::GdiPrintWindow, pw_bgra, pw_w, pw_h, None);
    }
    if let Some((blt_bgra, blt_w, blt_h, blt_black)) = try_bitblt() {
        if !blt_black {
            return (
                WindowSubMethod::GdiBitBlt,
                blt_bgra,
                blt_w,
                blt_h,
                Some(pw_bgra),
            );
        }
        return (
            WindowSubMethod::GdiPrintWindow,
            pw_bgra,
            pw_w,
            pw_h,
            Some(blt_bgra),
        );
    }
    (WindowSubMethod::GdiPrintWindow, pw_bgra, pw_w, pw_h, None)
}

#[cfg(test)]
fn choose_gdi_window_frame(
    pw_frame: (Vec<u8>, u32, u32),
    try_bitblt: impl FnOnce() -> Option<(Vec<u8>, u32, u32)>,
) -> (WindowSubMethod, Vec<u8>, u32, u32, Option<Vec<u8>>) {
    let (pw_bgra, pw_w, pw_h) = pw_frame;
    let pw_black = gdi::is_all_black_bgra(&pw_bgra, pw_w, pw_h);
    choose_gdi_window_frame_checked((pw_bgra, pw_w, pw_h, pw_black), || {
        try_bitblt().map(|(blt_bgra, blt_w, blt_h)| {
            let blt_black = gdi::is_all_black_bgra(&blt_bgra, blt_w, blt_h);
            (blt_bgra, blt_w, blt_h, blt_black)
        })
    })
}

/// One-shot probe of the window fallback chain (`PrintWindow` -> `BitBlt`) without drawing a cursor, preserving all
/// identity, display-affinity, hidden-window, and Z-order occlusion protections.
fn probe_window_fallback(
    hwnd_raw: u64,
    identity: gdi::WindowIdentity,
    policy: CapturePolicy,
    stop: &AtomicBool,
) -> ProbeOutcome {
    if policy.fail_gdi || stop.load(Ordering::Acquire) {
        return ProbeOutcome::Unavailable;
    }
    let hwnd = HWND(hwnd_raw as usize as _);
    if !window_exists_with_identity(hwnd_raw, identity)
        || is_window_minimized_or_cloaked(hwnd)
        || !gdi::window_display_affinity_allowed(hwnd)
    {
        return ProbeOutcome::Unavailable;
    }
    let mut saw_black = false;
    let mut pw_worker = gdi::PrintWindowWorker::new();
    match pw_worker.capture_into(
        hwnd,
        false,
        gdi::PRINT_WINDOW_THUMBNAIL_TIMEOUT,
        stop,
        Vec::new(),
    ) {
        Ok((bgra, w, h)) => {
            if !window_exists_with_identity(hwnd_raw, identity)
                || !gdi::window_display_affinity_allowed(hwnd)
            {
                return ProbeOutcome::Unavailable;
            }
            if black_frame::classify_bgra(&bgra, w, h) == FrameClass::Real {
                return ProbeOutcome::NonBlack("gdi_printwindow");
            }
            saw_black = true;
        }
        Err(
            gdi::PrintWindowError::DisplayAffinity
            | gdi::PrintWindowError::Cancelled
            | gdi::PrintWindowError::InvalidWindow,
        ) => return ProbeOutcome::Unavailable,
        Err(_) => {}
    }
    if stop.load(Ordering::Acquire) {
        return ProbeOutcome::Unavailable;
    }
    let mut dib = None;
    if let Ok((bgra, w, h)) = gdi::capture_window_bitblt(hwnd, false, &mut dib) {
        if !window_exists_with_identity(hwnd_raw, identity) {
            return ProbeOutcome::Unavailable;
        }
        if black_frame::classify_bgra(&bgra, w, h) == FrameClass::Real {
            return ProbeOutcome::NonBlack("gdi_bitblt");
        }
        saw_black = true;
    }
    if saw_black {
        ProbeOutcome::StillBlack
    } else {
        ProbeOutcome::Unavailable
    }
}

/// How long a window that is black both ways waits before `BitBlt` is tried again.
const BLACK_PROBE: Duration = Duration::from_millis(500);

fn run_window_fallback(
    config: WindowFallbackConfig,
    want: &(dyn Fn() -> bool + Send + Sync),
    mut deliver: Box<dyn FnMut(Frame) + Send>,
    stop: &AtomicBool,
    closed: &AtomicBool,
    on_closed: &(dyn Fn() + Send + Sync),
) {
    let _unthrottled = crate::throttle::Guard::acquire();
    let waiter = crate::throttle::Waiter::new();
    let _desktop = config.desktop.attach();
    let hwnd = HWND(config.hwnd_raw as usize as _);
    let interval = Duration::from_secs(1) / config.fps.clamp(1, 240);
    let buffers = BufferPool::new();
    let mut print_worker: Option<gdi::PrintWindowWorker> = None;
    let mut bitblt_dib: Option<gdi::MemDib> = None;
    let mut active_sub: Option<WindowSubMethod> = None;
    let mut printwindow_frames = 0u64;
    let mut bitblt_frames = 0u64;
    let mut switches = 0u64;
    let mut not_wanted_streak = 0u32;
    let mut next_black_probe: Option<Instant> = None;

    fn record_sub(
        active_sub: &mut Option<WindowSubMethod>,
        switches: &mut u64,
        next: WindowSubMethod,
        reason: &'static str,
    ) {
        if *active_sub != Some(next) {
            if let Some(prev) = *active_sub {
                *switches += 1;
                tracing::info!(
                    from = prev.label(),
                    to = next.label(),
                    reason,
                    "window fallback capture method switched"
                );
            } else {
                tracing::info!(
                    sub_method = next.label(),
                    reason,
                    "window fallback active sub-method"
                );
            }
            *active_sub = Some(next);
        }
    }

    while !stop.load(Ordering::Acquire) {
        if !window_exists_with_identity(config.hwnd_raw, config.identity) {
            closed.store(true, Ordering::Release);
            on_closed();
            break;
        }
        if is_window_minimized_or_cloaked(hwnd) {
            not_wanted_streak = 0;
            sleep_interruptible(&waiter, Duration::from_millis(30), stop);
            continue;
        }
        if !gdi::window_display_affinity_allowed(hwnd) {
            not_wanted_streak = 0;
            sleep_interruptible(&waiter, interval.min(Duration::from_millis(50)), stop);
            continue;
        }
        if !want() {
            not_wanted_streak = not_wanted_streak.saturating_add(1);
            sleep_interruptible(&waiter, not_wanted_backoff(not_wanted_streak), stop);
            continue;
        }
        not_wanted_streak = 0;
        let at = Instant::now();
        let worker = print_worker.get_or_insert_with(gdi::PrintWindowWorker::new);
        let pw_buf = buffers.take(0);
        match worker.capture_into_checked(
            hwnd,
            config.cursor,
            gdi::PRINT_WINDOW_LIVE_TIMEOUT,
            stop,
            pw_buf,
        ) {
            Ok((bgra, width, height, pw_black)) => {
                if !window_exists_with_identity(config.hwnd_raw, config.identity) {
                    buffers.put(bgra);
                    closed.store(true, Ordering::Release);
                    on_closed();
                    break;
                }
                let mut probed = false;
                let (chosen_sub, chosen_bgra, chosen_w, chosen_h, unused) =
                    choose_gdi_window_frame_checked((bgra, width, height, pw_black), || {
                        if next_black_probe.is_some_and(|next| at < next) {
                            return None;
                        }
                        probed = true;
                        let mut blt_buf = buffers.take(width as usize * height as usize * 4);
                        match gdi::capture_window_bitblt_into_checked(
                            hwnd,
                            config.cursor,
                            &mut bitblt_dib,
                            &mut blt_buf,
                        ) {
                            Ok((bw, bh, blt_black)) => Some((blt_buf, bw, bh, blt_black)),
                            Err(_) => {
                                buffers.put(blt_buf);
                                None
                            }
                        }
                    });
                if probed {
                    next_black_probe =
                        (chosen_sub == WindowSubMethod::GdiPrintWindow).then(|| at + BLACK_PROBE);
                }
                if let Some(unused_buf) = unused {
                    buffers.put(unused_buf);
                }
                if !window_exists_with_identity(config.hwnd_raw, config.identity) {
                    buffers.put(chosen_bgra);
                    closed.store(true, Ordering::Release);
                    on_closed();
                    break;
                }
                let reason = if chosen_sub == WindowSubMethod::GdiBitBlt {
                    "printwindow_black"
                } else {
                    "primary"
                };
                record_sub(&mut active_sub, &mut switches, chosen_sub, reason);
                match chosen_sub {
                    WindowSubMethod::GdiBitBlt => bitblt_frames += 1,
                    WindowSubMethod::GdiPrintWindow => printwindow_frames += 1,
                }
                deliver(Frame {
                    width: chosen_w,
                    height: chosen_h,
                    data: chosen_bgra,
                    at,
                    hdr: false,
                    gpu: None,
                    pool: Some(Arc::clone(&buffers)),
                });
            }
            Err(gdi::PrintWindowError::Cancelled) => {
                break;
            }
            Err(gdi::PrintWindowError::DisplayAffinity) => {}
            Err(pw_err) => {
                let blt_reason = match pw_err {
                    gdi::PrintWindowError::TimedOut => "printwindow_timeout",
                    gdi::PrintWindowError::Hung => "printwindow_hung",
                    _ => "printwindow_failed",
                };
                let mut blt_buf = buffers.take(0);
                match gdi::capture_window_bitblt_into(
                    hwnd,
                    config.cursor,
                    &mut bitblt_dib,
                    &mut blt_buf,
                ) {
                    Ok((width, height)) => {
                        if !window_exists_with_identity(config.hwnd_raw, config.identity) {
                            buffers.put(blt_buf);
                            closed.store(true, Ordering::Release);
                            on_closed();
                            break;
                        }
                        record_sub(
                            &mut active_sub,
                            &mut switches,
                            WindowSubMethod::GdiBitBlt,
                            blt_reason,
                        );
                        bitblt_frames += 1;
                        deliver(Frame {
                            width,
                            height,
                            data: blt_buf,
                            at,
                            hdr: false,
                            gpu: None,
                            pool: Some(Arc::clone(&buffers)),
                        });
                    }
                    Err(_) => {
                        buffers.put(blt_buf);
                    }
                }
            }
        }
        sleep_interruptible(&waiter, interval.saturating_sub(at.elapsed()), stop);
    }

    drop(print_worker);
    drop(bitblt_dib);
    buffers.clear();
    tracing::info!(
        method = "window_fallback",
        printwindow_frames,
        bitblt_frames,
        switches,
        "window fallback capture stopped"
    );
}

/// Captures one DXGI desktop duplication frame for a display without a pointer.
pub(crate) fn capture_display_duplication_once(monitor: HMONITOR) -> Result<(Vec<u8>, u32, u32)> {
    let (adapter, output, desktop, _) = duplication::find_output(monitor, None)
        .ok_or_else(|| Error::unavailable("Selected display is no longer available"))?;
    let (device, context) = create_device_on(Some(&adapter))?;
    let mut duplicator = Duplicator::new(&device, &output, desktop)
        .map_err(|refused| Error::unavailable(format!("desktop duplication refused: {refused}")))?;
    for _ in 0..4 {
        match duplicator.acquire(50) {
            Acquired::Frame {
                texture,
                last_present_time,
            } => {
                if last_present_time == 0 {
                    drop(texture);
                    duplicator.release();
                    continue;
                }
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                // SAFETY: read-only descriptor query on live texture.
                unsafe {
                    texture.GetDesc(&raw mut desc);
                }
                if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM || desc.Width == 0 || desc.Height == 0
                {
                    drop(texture);
                    duplicator.release();
                    return Err(Error::unavailable("unsupported DXGI duplication format"));
                }
                let crop = Crop {
                    x: 0,
                    y: 0,
                    width: desc.Width,
                    height: desc.Height,
                };
                // SAFETY: `texture` belongs to `device` and `crop` covers the full texture.
                // Flushes and drops `texture` before `duplicator.release()`.
                let staging = unsafe { copy_crop_to_staging(&device, &context, texture, crop) };
                duplicator.release();
                let staging = staging?;
                // SAFETY: `staging` was created on `device` with `(crop.width, crop.height)` BGRA.
                let bgra = unsafe { read_staging_to_bgra(&context, &staging, crop.width, crop.height) }?;
                return Ok((bgra, crop.width, crop.height));
            }
            Acquired::Timeout => continue,
            Acquired::Lost => return Err(Error::unavailable("desktop duplication lost")),
        }
    }
    Err(Error::unavailable("desktop duplication produced no frame"))
}

/// Captures one frame through Windows Graphics Capture with a bounded timeout, for thumbnail fallback.
pub(crate) fn capture_wgc_once(
    source: SourceId,
    timeout: Duration,
    policy: CapturePolicy,
) -> Result<(Vec<u8>, u32, u32)> {
    if duplication::os_build() < duplication::GRAPHICS_CAPTURE_MIN_BUILD {
        return Err(Error::unavailable(
            "Windows Graphics Capture skipped below Windows 11",
        ));
    }
    // SAFETY: WinRT activation needs an initialized MTA on this thread.
    unsafe {
        static MTA: std::sync::OnceLock<()> = std::sync::OnceLock::new();
        MTA.get_or_init(|| {
            let _ = CoIncrementMTAUsage();
        });
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let (send, receive) = std::sync::mpsc::sync_channel::<Frame>(1);
    let cancel = AtomicBool::new(false);
    let captured = Arc::new(AtomicBool::new(false));
    let want_flag = Arc::clone(&captured);
    let capture = Capture::start_graphics_capture_with_policy(
        StartParams {
            source,
            cursor: false,
            fps: 30,
            policy,
        },
        timeout,
        &cancel,
        move || !want_flag.load(Ordering::Acquire),
        move |frame| {
            if !captured.swap(true, Ordering::AcqRel) {
                let _ = send.try_send(frame);
            }
        },
        || {},
    )?;
    capture.begin_frames()?;
    let mut frame = receive
        .recv_timeout(timeout)
        .map_err(|_| Error::unavailable("the source produced no picture"))?;
    let result = (std::mem::take(&mut frame.data), frame.width, frame.height);
    drop(frame);
    drop(capture);
    Ok(result)
}

fn refusal(error: &windows::core::Error) -> Error {
    if error.code().0 as u32 == ACCESS_DENIED {
        Error::WindowsCaptureDenied
    } else {
        Error::unavailable(format!("Screen capture could not be started: {error}"))
    }
}

fn failed(what: &str, error: &windows::core::Error) -> Error {
    Error::unavailable(format!(
        "Screen capture could not be started ({what}): {error}"
    ))
}

fn min_update_interval_100ns(fps: u32) -> Option<i64> {
    if fps >= 60 {
        None
    } else {
        Some((10_000_000_i64 / i64::from(fps.clamp(1, 240))) * 9 / 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_crop_to_staging_drops_source_texture_before_release_and_reads_crop() {
        let Ok((device, context)) = create_device() else {
            return;
        };
        let init: Vec<u8> = (0..16 * 16)
            .flat_map(|i| [(i & 0xFF) as u8, 180, 40, 255])
            .collect();
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 16,
            Height: 16,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let sub = D3D11_SUBRESOURCE_DATA {
            pSysMem: init.as_ptr().cast(),
            SysMemPitch: 16 * 4,
            SysMemSlicePitch: 0,
        };
        let mut texture = None;
        // SAFETY: local descriptor and initialized slice outlive `CreateTexture2D`.
        unsafe {
            device
                .CreateTexture2D(&desc, Some(&sub), Some(&mut texture))
                .expect("CreateTexture2D");
        }
        let texture = texture.expect("source texture");
        let base_refs = unsafe { com_refcount(&texture) };
        let crop = Crop {
            x: 4,
            y: 4,
            width: 8,
            height: 8,
        };
        // SAFETY: `texture` belongs to `device` and `crop` fits within 16x16.
        let staging =
            unsafe { copy_crop_to_staging(&device, &context, texture.clone(), crop) }
                .expect("copy_crop_to_staging");
        // The clone handed into `copy_crop_to_staging` must already be dropped before any `ReleaseFrame`.
        let after_refs = unsafe { com_refcount(&texture) };
        assert_eq!(after_refs, base_refs);
        // SAFETY: `staging` is 8x8 BGRA on `device`.
        let bgra = unsafe { read_staging_to_bgra(&context, &staging, 8, 8) }.expect("readback");
        assert_eq!(bgra.len(), 8 * 8 * 4);
        assert_eq!(&bgra[..4], &[(4 * 16 + 4) as u8, 180, 40, 255]);
    }

    #[test]
    fn window_fallback_stops_immediately_when_window_identity_mismatches() {
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 160,
                h: 120,
                rgb: (0, 220, 0),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let hwnd = host.hwnds[0];
            let real_id = gdi::window_identity(hwnd).expect("window identity");
            let wrong_pid = gdi::WindowIdentity {
                pid: real_id.pid.wrapping_add(1),
                tid: real_id.tid,
            };
            let wrong_tid = gdi::WindowIdentity {
                pid: real_id.pid,
                tid: real_id.tid.wrapping_add(1),
            };
            let source = SourceId::Window(hwnd.0 as usize as u64);
            let cancel = AtomicBool::new(false);

            // Starting with a mismatched pid or tid (simulating a recycled HWND) must be rejected.
            for wrong in [wrong_pid, wrong_tid] {
                let res = Capture::prepare_with_policy(
                    StartParams {
                        source,
                        cursor: false,
                        fps: 30,
                        policy: CapturePolicy {
                            deny_wgc: true,
                            fail_duplication: true,
                            expected_window_identity: Some(wrong),
                            ..CapturePolicy::default()
                        },
                    },
                    &cancel,
                    || true,
                    |_| {},
                    || {},
                );
                assert!(
                    res.is_err(),
                    "WindowFallback must reject mismatched identity {wrong:?}"
                );
            }

            // Running `run_window_fallback` directly with a stale identity must deliver 0 frames and mark closed.
            let stop = AtomicBool::new(false);
            let closed = AtomicBool::new(false);
            let delivered = Arc::new(AtomicU64::new(0));
            let delivered_cb = Arc::clone(&delivered);
            run_window_fallback(
                WindowFallbackConfig {
                    hwnd_raw: hwnd.0 as usize as u64,
                    identity: wrong_pid,
                    cursor: false,
                    fps: 30,
                    desktop: gdi::ThreadDesktop::current(),
                },
                &|| true,
                Box::new(move |_| {
                    delivered_cb.fetch_add(1, Ordering::AcqRel);
                }),
                &stop,
                &closed,
                &|| {},
            );
            assert!(closed.load(Ordering::Acquire));
            assert_eq!(delivered.load(Ordering::Acquire), 0);
        });
    }

    #[test]
    fn stopping_window_fallback_while_print_window_hangs_returns_promptly() {
        use std::sync::mpsc;
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let desk = gdi::ThreadDesktop::current();
            let (ready_tx, ready_rx) = mpsc::channel::<usize>();
            let release = Arc::new(AtomicBool::new(false));
            let release_owner = Arc::clone(&release);

            let owner = std::thread::spawn(move || {
                let _desktop = desk.attach();
                let win =
                    gdi::tests::SolidTestWindow::new(20, 20, 120, 90, (40, 90, 200), WS_EX_NOACTIVATE);
                win.pump();
                let _ = ready_tx.send(win.hwnd.0 as usize);
                while !release_owner.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                win.pump();
                drop(win);
            });

            let hwnd = HWND(ready_rx.recv().expect("hung hwnd") as _);
            let source = SourceId::Window(hwnd.0 as usize as u64);
            let cancel = AtomicBool::new(false);
            let capture = Capture::prepare_with_policy(
                StartParams {
                    source,
                    cursor: false,
                    fps: 30,
                    policy: CapturePolicy {
                        deny_wgc: true,
                        fail_duplication: true,
                        ..CapturePolicy::default()
                    },
                },
                &cancel,
                || true,
                |_| {},
                || {},
            )
            .expect("window fallback should start");
            capture.begin_frames().expect("begin frames");

            let wait_hang = Instant::now() + Duration::from_secs(2);
            while !gdi::is_print_window_in_flight(hwnd) && Instant::now() < wait_hang {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                gdi::is_print_window_in_flight(hwnd),
                "PrintWindow should be blocked on the hung window"
            );

            let stop_started = Instant::now();
            drop(capture);
            let stop_elapsed = stop_started.elapsed();
            assert!(
                stop_elapsed < Duration::from_millis(200),
                "stopping while PrintWindow hangs must return promptly (~100 ms), took {stop_elapsed:?}"
            );

            release.store(true, Ordering::Release);
            owner.join().expect("owner thread");
            let cleanup_deadline = Instant::now() + Duration::from_secs(2);
            while gdi::is_print_window_in_flight(hwnd) && Instant::now() < cleanup_deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(!gdi::is_print_window_in_flight(hwnd));
        });
    }

    #[test]
    fn choose_gdi_window_frame_falls_back_to_bitblt_on_black_and_preserves_true_black() {
        let black_gdi = vec![0u8; 4 * 4 * 4]; // classic GDI black has A == 0
        let green: Vec<u8> = [0, 220, 0, 255].repeat(4 * 4);

        // PrintWindow black + BitBlt non-black -> chooses BitBlt.
        let (sub, data, w, h, unused) =
            choose_gdi_window_frame((black_gdi.clone(), 4, 4), || Some((green.clone(), 4, 4)));
        assert_eq!(sub, WindowSubMethod::GdiBitBlt);
        assert_eq!((w, h), (4, 4));
        assert_eq!(data, green);
        assert!(unused.is_some());

        // PrintWindow black + BitBlt also black (genuinely black window) -> still delivers black frame!
        let (sub, data, w, h, unused) =
            choose_gdi_window_frame((black_gdi.clone(), 4, 4), || Some((black_gdi.clone(), 4, 4)));
        assert_eq!(sub, WindowSubMethod::GdiPrintWindow);
        assert_eq!((w, h), (4, 4));
        assert_eq!(data, black_gdi);
        assert!(unused.is_some());

        // PrintWindow black + BitBlt unavailable -> still delivers black frame!
        let (sub, data, _, _, _) = choose_gdi_window_frame((black_gdi.clone(), 4, 4), || None);
        assert_eq!(sub, WindowSubMethod::GdiPrintWindow);
        assert_eq!(data, black_gdi);
    }

    #[test]
    fn a_denied_borderless_request_keeps_the_capture() {
        assert!(allow_denied_borderless(Err(Error::WindowsCaptureDenied)).is_ok());
        assert!(allow_denied_borderless(Ok(ConsentOutcome::TimedOut)).is_ok());
        assert!(allow_denied_borderless(Err(Error::unavailable("cancelled"))).is_err());
    }

    #[test]
    fn window_fallback_delivers_genuinely_black_gdi_window_as_black() {
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 160,
                h: 120,
                rgb: (0, 0, 0),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = SourceId::Window(host.hwnds[0].0 as usize as u64);
            let cancel = AtomicBool::new(false);
            let (tx, rx) = std::sync::mpsc::sync_channel::<Frame>(2);
            let capture = Capture::prepare_with_policy(
                StartParams {
                    source,
                    cursor: false,
                    fps: 30,
                    policy: CapturePolicy {
                        deny_wgc: true,
                        fail_duplication: true,
                        ..CapturePolicy::default()
                    },
                },
                &cancel,
                || true,
                move |frame| {
                    let _ = tx.try_send(frame);
                },
                || {},
            )
            .expect("window fallback should start");
            capture.begin_frames().expect("begin frames");

            let frame = rx
                .recv_timeout(Duration::from_secs(2))
                .expect("a genuinely black GDI window must deliver a black frame");
            assert_eq!((frame.width, frame.height), (160, 120));
            assert!(gdi::is_all_black_bgra(&frame.data, frame.width, frame.height));
            drop(capture);
        });
    }

    #[test]
    fn gdi_display_resolves_replaced_monitor_handle_by_device_name() {
        let display1: Vec<u16> = r"\\.\DISPLAY1".encode_utf16().collect();
        let display2: Vec<u16> = r"\\.\DISPLAY2".encode_utf16().collect();
        let active = vec![(300u64, display1.as_slice()), (100u64, display2.as_slice())];

        // Mode switch replaced HMONITOR 100 -> 300 while keeping \\.\DISPLAY1.
        assert_eq!(
            resolve_monitor_handle(100, Some(&display1), &active),
            Some(300)
        );
        assert_eq!(
            resolve_fallback_display_source(100, Some(&display1), &active),
            Some(SourceId::Display(300))
        );
        // If \\.\DISPLAY1 is unplugged, another display reusing handle 100 must NOT match.
        let unplugged = vec![(100u64, display2.as_slice())];
        assert_eq!(resolve_monitor_handle(100, Some(&display1), &unplugged), None);
        assert_eq!(
            resolve_fallback_display_source(100, Some(&display1), &unplugged),
            None
        );
        // `monitor_matches_device_name` rejects a reused HMONITOR belonging to a different display.
        assert!(monitor_matches_device_name(Some(&display1), Some(&display1)));
        assert!(!monitor_matches_device_name(Some(&display2), Some(&display1)));
        assert!(!monitor_matches_device_name(None, Some(&display1)));
        assert!(monitor_matches_device_name(Some(&display2), None));
        // Without a device name, falls back to exact handle matching.
        assert_eq!(resolve_monitor_handle(100, None, &active), Some(100));
        assert_eq!(resolve_monitor_handle(999, None, &active), None);
    }

    #[test]
    fn monitor_rect_matching_device_rejects_mismatched_device_name_on_real_monitor() {
        let Some(monitors) = active_monitors() else {
            return;
        };
        let Some((handle, name)) = monitors.into_iter().find(|(_, n)| !n.is_empty()) else {
            return;
        };
        let monitor = HMONITOR(handle as usize as _);
        assert!(monitor_rect_matching_device(monitor, Some(&name)).is_some());
        let wrong_name: Vec<u16> = r"\\.\DISPLAY999".encode_utf16().collect();
        assert!(
            monitor_rect_matching_device(monitor, Some(&wrong_name)).is_none(),
            "reused HMONITOR with wrong device name must be rejected"
        );
    }

    #[test]
    fn not_wanted_backoff_caps_idle_polling_and_resumes_with_latest_window_frame() {
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        assert_eq!(not_wanted_backoff(1), Duration::from_millis(1));
        assert_eq!(not_wanted_backoff(2), Duration::from_millis(2));
        assert_eq!(not_wanted_backoff(3), Duration::from_millis(4));
        assert_eq!(not_wanted_backoff(4), Duration::from_millis(15));
        assert_eq!(not_wanted_backoff(100), Duration::from_millis(15));

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 160,
                h: 120,
                rgb: (30, 170, 220),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = SourceId::Window(host.hwnds[0].0 as usize as u64);
            let cancel = AtomicBool::new(false);
            let allow = Arc::new(AtomicBool::new(false));
            let polls = Arc::new(AtomicU64::new(0));
            let allow_cb = Arc::clone(&allow);
            let polls_cb = Arc::clone(&polls);
            let (tx, rx) = std::sync::mpsc::sync_channel::<Frame>(2);
            let capture = Capture::prepare_with_policy(
                StartParams {
                    source,
                    cursor: false,
                    fps: 60,
                    policy: CapturePolicy {
                        deny_wgc: true,
                        ..CapturePolicy::default()
                    },
                },
                &cancel,
                move || {
                    polls_cb.fetch_add(1, Ordering::AcqRel);
                    allow_cb.load(Ordering::Acquire)
                },
                move |frame| {
                    let _ = tx.try_send(frame);
                },
                || {},
            )
            .expect("window fallback");
            capture.begin_frames().expect("begin frames");

            // While held (`want()` always false) for 200 ms, backoff (~15 ms) keeps polling well below 1000 Hz.
            std::thread::sleep(Duration::from_millis(200));
            let held_polls = polls.load(Ordering::Acquire);
            assert!(
                held_polls <= 40,
                "held window fallback polled too frequently in 200 ms: {held_polls}"
            );
            assert!(
                rx.try_recv().is_err(),
                "no frames should be delivered while held"
            );

            // Once `want()` resumes, the latest live window frame is delivered promptly (no lost update).
            allow.store(true, Ordering::Release);
            let frame = rx
                .recv_timeout(Duration::from_secs(2))
                .expect("expected live frame once want() resumed");
            assert_eq!((frame.width, frame.height), (160, 120));
            let center = ((frame.height / 2) * frame.width + (frame.width / 2)) as usize * 4;
            let (b, g, r) = (frame.data[center], frame.data[center + 1], frame.data[center + 2]);
            assert!(
                b > 180 && g > 130 && r < 60,
                "expected cyan target frame after resume, got BGRA=({b},{g},{r})"
            );
            drop(capture);
        });
    }

    #[test]
    fn window_fallback_reuses_buffer_pool_and_reaches_60_fps_pacing() {
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        gdi::tests::on_hidden_desktop(|| {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 40,
                y: 40,
                w: 160,
                h: 120,
                rgb: (20, 180, 90),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = SourceId::Window(host.hwnds[0].0 as usize as u64);
            let cancel = AtomicBool::new(false);
            let (tx, rx) = std::sync::mpsc::sync_channel::<Frame>(4);
            let capture = Capture::prepare_with_policy(
                StartParams {
                    source,
                    cursor: false,
                    fps: 60,
                    policy: CapturePolicy {
                        deny_wgc: true,
                        fail_duplication: true,
                        ..CapturePolicy::default()
                    },
                },
                &cancel,
                || true,
                move |frame| {
                    let _ = tx.try_send(frame);
                },
                || {},
            )
            .expect("60 fps window fallback");
            capture.begin_frames().expect("begin frames");

            // Warm up and collect frames over 500 ms, verifying pool reuse and near-60 fps delivery.
            let first = rx
                .recv_timeout(Duration::from_secs(2))
                .expect("first 60 fps frame");
            assert!(first.pool.is_some(), "fallback frames must use BufferPool");
            let mut seen_ptrs = std::collections::HashSet::new();
            seen_ptrs.insert(first.data.as_ptr() as usize);
            drop(first);

            let mut reused = false;
            let mut count = 0u32;
            let started = Instant::now();
            while started.elapsed() < Duration::from_millis(500) {
                if let Ok(frame) = rx.recv_timeout(Duration::from_millis(50)) {
                    assert!(frame.pool.is_some());
                    if !seen_ptrs.insert(frame.data.as_ptr() as usize) {
                        reused = true;
                    }
                    count += 1;
                    drop(frame);
                }
            }
            drop(capture);
            assert!(
                reused,
                "expected BufferPool to recycle BGRA buffer pointers across frames"
            );
            assert!(
                count >= 24,
                "expected 60 fps window fallback to deliver near 60 fps (~30 frames in 500 ms), got {count}"
            );
        });
    }

    #[test]
    fn gpu_frame_capture_id_isolates_foreign_device_frames() {
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        let Ok((device, context)) = create_device() else {
            return;
        };
        let mut pipeline = GpuNv12Pipeline::new(&device, &context, 64, 64).expect("pipeline");
        pipeline.set_capture_id(42);
        let init = vec![128u8; 64 * 64 * 4];
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 64,
            Height: 64,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let sub = D3D11_SUBRESOURCE_DATA {
            pSysMem: init.as_ptr().cast(),
            SysMemPitch: 64 * 4,
            SysMemSlicePitch: 0,
        };
        let mut src = None;
        // SAFETY: local descriptor and initialized slice outlive `CreateTexture2D`.
        unsafe {
            device
                .CreateTexture2D(&desc, Some(&sub), Some(&mut src))
                .expect("CreateTexture2D");
        }
        let src = src.expect("src texture");
        let crop = Crop {
            x: 0,
            y: 0,
            width: 64,
            height: 64,
        };
        // SAFETY: `src` belongs to `device` and `crop` covers 64x64.
        let gpu = unsafe { pipeline.convert(&device, &context, &src, (64, 64), crop) }
            .expect("convert")
            .expect("gpu frame");
        assert_eq!(gpu.capture_id, 42);
        assert!(gpu_frame_belongs_to_capture(gpu.capture_id, 42));
        assert!(!gpu_frame_belongs_to_capture(gpu.capture_id, 43));

        // A live `Capture` with a different `id` must refuse the foreign `GpuFrame` on every GPU entry point.
        gdi::tests::on_hidden_desktop(move || {
            let host = gdi::tests::PumpedWindowHost::spawn(vec![gdi::tests::TestWindowSpec {
                x: 20,
                y: 20,
                w: 80,
                h: 60,
                rgb: (10, 200, 10),
                ex_style: WS_EX_NOACTIVATE,
            }]);
            let source = SourceId::Window(host.hwnds[0].0 as usize as u64);
            let cancel = AtomicBool::new(false);
            let mut capture = Capture::prepare_with_policy(
                StartParams {
                    source,
                    cursor: false,
                    fps: 15,
                    policy: CapturePolicy {
                        deny_wgc: true,
                        fail_duplication: true,
                        ..CapturePolicy::default()
                    },
                },
                &cancel,
                || false,
                |_| {},
                || {},
            )
            .expect("capture");
            assert_ne!(capture.id(), gpu.capture_id);
            assert!(capture.prepare_encode_gpu(&gpu).is_none());
            let mut yuv = Vec::new();
            assert!(capture.read_nv12_frame(&gpu, &mut yuv).is_err());
            assert!(capture.read_nv12_frame_async(&gpu, &mut yuv).is_err());
            assert!(capture.read_gpu_preview(&gpu, 64, 64, 32, 32).is_none());
            capture.finish_encode_gpu(&gpu);
            drop(capture);
        });
    }

    #[test]
    fn restoring_deliver_callback_on_late_setup_failure_preserves_fallback() {
        let cancel = AtomicBool::new(false);
        let display = SourceId::Display(1);
        let delivered = Arc::new(AtomicU64::new(0));
        let delivered_cb = Arc::clone(&delivered);
        let mut deliver: Option<Box<dyn FnMut(Frame) + Send>> = Some(Box::new(move |_| {
            delivered_cb.fetch_add(1, Ordering::AcqRel);
        }));
        let chain = fallback_chain(Method::GraphicsCapture, display, true);
        let chosen = run_fallback_chain(&chain, display, 26_100, None, &cancel, |method| {
            match method {
                Method::GraphicsCapture => {
                    // Simulate taking `deliver` and restoring it on late setup error (e.g. `FrameArrived`/`Closed`).
                    let taken = deliver.take().expect("deliver present for first method");
                    deliver = Some(taken);
                    Err(Error::unavailable("late WGC setup error"))
                }
                Method::Duplication => {
                    let mut cb = deliver
                        .take()
                        .ok_or_else(|| Error::unavailable("capture callback unavailable"))?;
                    cb(Frame {
                        width: 2,
                        height: 2,
                        data: vec![0; 16],
                        at: Instant::now(),
                        hdr: false,
                        gpu: None,
                        pool: None,
                    });
                    Ok(method)
                }
                _ => unreachable!(),
            }
        })
        .expect("fallback method should still receive deliver callback");
        assert_eq!(chosen, Method::Duplication);
        assert_eq!(delivered.load(Ordering::Acquire), 1);
    }

    #[test]
    fn consent_wait_re_queries_after_denial_and_respects_short_timeout() {
        let cancel = AtomicBool::new(false);
        // Denial is not statically cached: a subsequent Allowed query succeeds.
        let denied = wait_consent_operation(
            Instant::now() + Duration::from_secs(1),
            &cancel,
            || ConsentPoll::Completed(AppCapabilityAccessStatus::DeniedByUser),
        );
        assert!(matches!(denied, Err(Error::WindowsCaptureDenied)));
        let allowed = wait_consent_operation(
            Instant::now() + Duration::from_secs(1),
            &cancel,
            || ConsentPoll::Completed(AppCapabilityAccessStatus::Allowed),
        );
        assert_eq!(allowed.unwrap(), ConsentOutcome::Proceed);

        // Short timeout returns promptly instead of stalling for CONSENT_TIMEOUT (20 s / 40 s).
        let started = Instant::now();
        let timed_out = wait_consent_operation(
            Instant::now() + Duration::from_millis(40),
            &cancel,
            || ConsentPoll::Pending,
        );
        assert_eq!(timed_out.unwrap(), ConsentOutcome::TimedOut);
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "consent wait exceeded bounded timeout: {:?}",
            started.elapsed()
        );

        // Cancel stops waiting immediately.
        cancel.store(true, Ordering::Release);
        let cancelled = wait_consent_operation(
            Instant::now() + Duration::from_secs(10),
            &cancel,
            || ConsentPoll::Pending,
        );
        assert!(matches!(cancelled, Err(Error::Unavailable(_))));
    }

    #[test]
    fn wgc_silent_timer_caps_sleep_jumps_and_resets_cleanly() {
        let mut timer = WgcSilentTimer::default();
        let t0 = Instant::now();
        // First observation arms the timer at 0 elapsed.
        assert_eq!(timer.advance(t0), Duration::ZERO);
        // Normal 50 ms worker ticks accumulate faithfully.
        assert_eq!(
            timer.advance(t0 + Duration::from_millis(50)),
            Duration::from_millis(50)
        );
        // A 60-second laptop sleep / Modern Standby jump counts as at most WGC_SILENT_MAX_STEP (250 ms),
        // never instantaneously expiring the 5-second fallback threshold.
        let after_sleep = timer.advance(t0 + Duration::from_secs(60));
        assert_eq!(after_sleep, Duration::from_millis(50) + WGC_SILENT_MAX_STEP);
        assert!(after_sleep < GRAPHICS_CAPTURE_STALE);

        // Reset clears both elapsed and anchor.
        timer.reset();
        assert_eq!(
            timer.advance(t0 + Duration::from_secs(120)),
            Duration::ZERO
        );
    }

    #[test]
    fn should_fallback_from_wgc_only_switches_when_never_delivered_for_five_seconds() {
        let s = Duration::from_secs;
        // Never delivered, alive, visible, unheld: waits the full 5 seconds then switches.
        assert!(!should_fallback_from_wgc(
            Method::GraphicsCapture,
            false,
            Duration::from_millis(4_999),
            true,
            false,
            false,
        ));
        assert!(should_fallback_from_wgc(
            Method::GraphicsCapture,
            false,
            s(5),
            true,
            false,
            false,
        ));
        // A share that has ever delivered a frame through WGC is NEVER switched (still desktop, paused game,
        // secondary monitor during fullscreen, or sleep).
        assert!(!should_fallback_from_wgc(
            Method::GraphicsCapture,
            true,
            s(60),
            true,
            false,
            false,
        ));
        // A minimized or cloaked window is never switched while hidden.
        assert!(!should_fallback_from_wgc(
            Method::GraphicsCapture,
            false,
            s(10),
            true,
            true,
            false,
        ));
        // A held share or closed source is not switched.
        assert!(!should_fallback_from_wgc(
            Method::GraphicsCapture,
            false,
            s(10),
            true,
            false,
            true,
        ));
        assert!(!should_fallback_from_wgc(
            Method::GraphicsCapture,
            false,
            s(10),
            false,
            false,
            false,
        ));
        // Non-WGC backends never trigger a switch (no ping-pong).
        for method in [Method::Duplication, Method::GdiDisplay, Method::WindowFallback] {
            assert!(!should_fallback_from_wgc(
                method,
                false,
                s(10),
                true,
                false,
                false,
            ));
        }
    }

    #[test]
    fn capture_policy_parses_fallback_seam_values() {
        assert_eq!(CapturePolicy::parse(""), CapturePolicy::default());
        assert_eq!(
            CapturePolicy::parse("deny_wgc"),
            CapturePolicy {
                deny_wgc: true,
                ..CapturePolicy::default()
            }
        );
        assert_eq!(
            CapturePolicy::parse("deny_wgc_dxgi"),
            CapturePolicy {
                deny_wgc: true,
                fail_duplication: true,
                ..CapturePolicy::default()
            }
        );
        assert_eq!(
            CapturePolicy::parse("stale_wgc"),
            CapturePolicy {
                stale_wgc: true,
                ..CapturePolicy::default()
            }
        );
    }

    #[test]
    fn display_fallback_chain_tries_wgc_then_duplication_then_gdi() {
        let cancel = AtomicBool::new(false);
        let display = SourceId::Display(1);
        assert_eq!(
            fallback_chain(Method::GraphicsCapture, display, true),
            vec![Method::GraphicsCapture, Method::Duplication, Method::GdiDisplay]
        );
        assert_eq!(
            fallback_chain(Method::Duplication, display, true),
            vec![Method::Duplication, Method::GraphicsCapture, Method::GdiDisplay]
        );

        // WGC refused -> lands on Duplication.
        let mut tried = Vec::new();
        let chosen = run_fallback_chain(
            &fallback_chain(Method::GraphicsCapture, display, true),
            display,
            26_100,
            None,
            &cancel,
            |m| {
                tried.push(m);
                match m {
                    Method::GraphicsCapture => Err(Error::WindowsCaptureDenied),
                    Method::Duplication => Ok(m),
                    _ => unreachable!(),
                }
            },
        )
        .unwrap();
        assert_eq!(chosen, Method::Duplication);
        assert_eq!(tried, vec![Method::GraphicsCapture, Method::Duplication]);

        // WGC refused + Duplication fails -> lands on GdiDisplay.
        tried.clear();
        let chosen = run_fallback_chain(
            &fallback_chain(Method::GraphicsCapture, display, true),
            display,
            26_100,
            None,
            &cancel,
            |m| {
                tried.push(m);
                match m {
                    Method::GraphicsCapture => Err(Error::WindowsCaptureDenied),
                    Method::Duplication => Err(Error::unavailable("dxgi refused")),
                    Method::GdiDisplay => Ok(m),
                    _ => unreachable!(),
                }
            },
        )
        .unwrap();
        assert_eq!(chosen, Method::GdiDisplay);
        assert_eq!(
            tried,
            vec![Method::GraphicsCapture, Method::Duplication, Method::GdiDisplay]
        );

        // Every method fails after WGC refusal -> WindowsCaptureDenied.
        let err = run_fallback_chain::<()>(
            &fallback_chain(Method::GraphicsCapture, display, true),
            display,
            26_100,
            None,
            &cancel,
            |m| match m {
                Method::GraphicsCapture => Err(Error::WindowsCaptureDenied),
                _ => Err(Error::unavailable("failed")),
            },
        )
        .unwrap_err();
        assert!(matches!(err, Error::WindowsCaptureDenied), "{err:?}");

        // Every method fails WITHOUT WGC refusal -> concrete Unavailable error, not WindowsCaptureDenied.
        let err = run_fallback_chain::<()>(
            &fallback_chain(Method::GraphicsCapture, display, true),
            display,
            26_100,
            None,
            &cancel,
            |_| Err(Error::unavailable("hardware missing")),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Unavailable(_)), "{err:?}");
    }

    #[test]
    fn window_fallback_chain_orders_wgc_then_fallback_and_starts_in_fallback_on_build_19045() {
        let cancel = AtomicBool::new(false);
        let window = SourceId::Window(1);

        // Build 19045 starts directly in WindowFallback (never invokes WGC).
        let win10_initial = duplication::method(19_045, window, true);
        assert_eq!(win10_initial, Method::WindowFallback);
        assert_eq!(
            fallback_chain(win10_initial, window, true),
            vec![Method::WindowFallback]
        );

        // Build 26100 tries WGC then WindowFallback.
        let win11_initial = duplication::method(26_100, window, true);
        assert_eq!(win11_initial, Method::GraphicsCapture);
        let chain = fallback_chain(win11_initial, window, true);
        assert_eq!(chain, vec![Method::GraphicsCapture, Method::WindowFallback]);

        let mut tried = Vec::new();
        let chosen = run_fallback_chain(&chain, window, 26_100, None, &cancel, |m| {
            tried.push(m);
            match m {
                Method::GraphicsCapture => Err(Error::WindowsCaptureDenied),
                Method::WindowFallback => Ok(m),
                _ => unreachable!(),
            }
        })
        .unwrap();
        assert_eq!(chosen, Method::WindowFallback);
        assert_eq!(tried, vec![Method::GraphicsCapture, Method::WindowFallback]);

        // Both WGC refusal and WindowFallback failure -> WindowsCaptureDenied.
        let err = run_fallback_chain::<()>(&chain, window, 26_100, None, &cancel, |m| match m {
            Method::GraphicsCapture => Err(Error::WindowsCaptureDenied),
            _ => Err(Error::unavailable("window fallback failed")),
        })
        .unwrap_err();
        assert!(matches!(err, Error::WindowsCaptureDenied), "{err:?}");
    }

    #[test]
    fn window_fallback_on_covered_window_delivers_target_color_and_never_uses_dxgi_crop() {
        use windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE;

        let _lock = gdi::gdi_test_lock();
        gdi::tests::on_hidden_desktop(move || {
            // Green target window covered by a red opaque window on top.
            let host = gdi::tests::PumpedWindowHost::spawn(vec![
                gdi::tests::TestWindowSpec {
                    x: 40,
                    y: 40,
                    w: 160,
                    h: 120,
                    rgb: (0, 220, 0),
                    ex_style: WS_EX_NOACTIVATE,
                },
                gdi::tests::TestWindowSpec {
                    x: 40,
                    y: 40,
                    w: 160,
                    h: 120,
                    rgb: (220, 0, 0),
                    ex_style: WS_EX_NOACTIVATE,
                },
            ]);
            let source = SourceId::Window(host.hwnds[0].0 as usize as u64);
            let cancel = AtomicBool::new(false);
            let (tx, rx) = std::sync::mpsc::sync_channel::<Frame>(2);
            let capture = Capture::prepare_with_policy(
                StartParams {
                    source,
                    cursor: false,
                    fps: 30,
                    policy: CapturePolicy {
                        deny_wgc: true,
                        fail_duplication: false,
                        ..CapturePolicy::default()
                    },
                },
                &cancel,
                || true,
                move |frame| {
                    let _ = tx.try_send(frame);
                },
                || {},
            )
            .expect("window fallback should start when WGC is denied");
            assert_eq!(capture.method(), Method::WindowFallback);
            capture.begin_frames().expect("begin frames");

            let frame = rx
                .recv_timeout(Duration::from_secs(3))
                .expect("expected live frame from window fallback");
            assert_eq!((frame.width, frame.height), (160, 120));
            assert!(frame.gpu.is_none());
            let center = ((frame.height / 2) * frame.width + (frame.width / 2)) as usize * 4;
            let (b, g, r) = (frame.data[center], frame.data[center + 1], frame.data[center + 2]);
            assert!(
                g > 180 && r < 40 && b < 40,
                "expected green target pixels, got BGRA=({b},{g},{r})"
            );
            drop(capture);

            // Disabling GDI on a window share fails even when `fail_duplication: false`, proving window fallback
            // never falls back to cropped DXGI desktop duplication (and surfaces WindowsCaptureDenied after WGC denial).
            let err = Capture::prepare_with_policy(
                StartParams {
                    source,
                    cursor: false,
                    fps: 30,
                    policy: CapturePolicy {
                        deny_wgc: true,
                        fail_duplication: false,
                        fail_gdi: true,
                        ..CapturePolicy::default()
                    },
                },
                &cancel,
                || true,
                |_| {},
                || {},
            )
            .err()
            .expect("window fallback must fail without GDI instead of using DXGI crop");
            if duplication::os_build() >= duplication::GRAPHICS_CAPTURE_MIN_BUILD {
                assert!(matches!(err, Error::WindowsCaptureDenied), "{err:?}");
            }
        });
    }

    #[test]
    fn capture_denial_is_distinct_from_an_unavailable_source() {
        use windows::Win32::Foundation::{E_ACCESSDENIED, E_FAIL};
        let denied = windows::core::Error::from_hresult(E_ACCESSDENIED);
        let failed = windows::core::Error::from_hresult(E_FAIL);
        assert!(matches!(refusal(&denied), Error::WindowsCaptureDenied));
        assert!(matches!(refusal(&failed), Error::Unavailable(_)));
    }

    #[test]
    fn a_window_capture_never_turns_cursor_capture_off() {
        // The clip buffer and the picker thumbnails ask for no cursor, Go Live for one: a window keeps the default.
        assert_eq!(cursor_capture(SourceId::Window(0x1234), false), None);
        assert_eq!(cursor_capture(SourceId::Window(0x1234), true), None);
        assert_eq!(cursor_capture(SourceId::Display(1), false), Some(false));
        assert_eq!(cursor_capture(SourceId::Display(1), true), Some(true));
    }

    #[test]
    fn min_update_interval_scales_with_target_fps() {
        assert_eq!(min_update_interval_100ns(30), Some(299_999));
        assert_eq!(min_update_interval_100ns(60), None);
        assert_eq!(min_update_interval_100ns(120), None);
        assert!(min_update_interval_100ns(0) > min_update_interval_100ns(30));
    }

    #[test]
    fn frame_drop_recycles_buffer_up_to_pool_limit() {
        let pool = BufferPool::new();
        let data = pool.take(4096);
        let ptr = data.as_ptr();
        let cap = data.capacity();
        assert!(cap >= 4096);

        let frame = Frame {
            width: 32,
            height: 32,
            data,
            at: Instant::now(),
            hdr: false,
            gpu: None,
            pool: Some(Arc::clone(&pool)),
        };
        drop(frame);

        let reused = pool.take(4096);
        assert_eq!(reused.as_ptr(), ptr);
        assert_eq!(reused.capacity(), cap);
        assert!(reused.is_empty());

        for _ in 0..(FRAME_POOL_LIMIT + 3) {
            pool.put(vec![0u8; 4096]);
        }
        assert_eq!(pool.len(), FRAME_POOL_LIMIT);
    }

    #[test]
    fn buffer_pool_clear_drops_buffers_and_rejects_late_frame_returns() {
        let pool = BufferPool::new();
        let in_flight = pool.take(8192);
        pool.put(vec![0u8; 8192]);
        assert_eq!(pool.len(), 1);

        let frame = Frame {
            width: 64,
            height: 32,
            data: in_flight,
            at: Instant::now(),
            hdr: false,
            gpu: None,
            pool: Some(Arc::clone(&pool)),
        };

        pool.clear();
        assert_eq!(pool.len(), 0);
        assert_eq!(pool.buffers.lock().unwrap().capacity(), 0);

        // An in-flight Frame dropped after Capture::drop must not repopulate the closed pool.
        drop(frame);
        pool.put(vec![0u8; 8192]);
        assert_eq!(pool.len(), 0);
        assert_eq!(pool.buffers.lock().unwrap().capacity(), 0);
    }

    #[test]
    fn drain_latest_drops_superseded_frames_immediately_and_handles_empty() {
        use std::cell::Cell;
        use std::collections::VecDeque;
        use std::rc::Rc;

        struct Counted(usize, Rc<Cell<usize>>);
        impl Drop for Counted {
            fn drop(&mut self) {
                self.1.set(self.1.get() + 1);
            }
        }

        let empty: Option<Counted> = drain_latest(|| None);
        assert!(empty.is_none());

        let drops = Rc::new(Cell::new(0));
        let mut queue: VecDeque<Counted> =
            (1..=4).map(|id| Counted(id, Rc::clone(&drops))).collect();
        let kept = drain_latest(|| queue.pop_front()).unwrap();
        assert_eq!(kept.0, 4);
        assert_eq!(drops.get(), 3);
        drop(kept);
        assert_eq!(drops.get(), 4);
    }

    /// The crop assumes a window's capture covers its extended frame bounds: the capture item's size must equal them.
    #[test]
    #[ignore = "reads the geometry of the windows on this desktop"]
    fn window_captures_cover_the_extended_frame_bounds() {
        let mut checked = 0;
        for source in super::super::sources().unwrap() {
            let SourceId::Window(handle) = source.id else {
                continue;
            };
            let window = HWND(handle as usize as _);
            let Some(super::super::enumerate::Geometry {
                frame,
                client_origin: origin,
                client_size: client,
            }) = super::super::enumerate::client_geometry(window)
            else {
                continue;
            };
            let Ok(item) = create_item(source.id) else {
                continue;
            };
            let size = item.Size().unwrap();
            println!(
                "{:?}: item {}x{}, frame {:?} = {}x{}, client at {:?} {:?}, shared {}x{}",
                source.name,
                size.Width,
                size.Height,
                frame,
                frame.2 - frame.0,
                frame.3 - frame.1,
                origin,
                client,
                source.width,
                source.height
            );
            assert_eq!(
                (size.Width, size.Height),
                (frame.2 - frame.0, frame.3 - frame.1)
            );
            checked += 1;
        }
        println!("{checked} windows checked");
    }

    #[test]
    fn a_window_with_no_first_picture_retries_early_then_at_the_normal_interval() {
        let step = |ms, n| opening_window_step(Duration::from_millis(ms), n);
        assert_eq!(step(749, 0), None);
        assert_eq!(step(750, 0), Some(Stale::Repaint));
        assert_eq!(step(1_999, 1), None);
        assert_eq!(step(2_000, 1), Some(Stale::Reset));
        assert_eq!(step(6_999, 2), None);
        assert_eq!(step(7_000, 2), Some(Stale::Reset));
        assert_eq!(step(12_000, 3), Some(Stale::Reset));
    }

    #[test]
    fn a_stale_source_is_repainted_after_five_seconds_then_reset_every_five() {
        let s = Duration::from_secs;
        assert_eq!(GRAPHICS_CAPTURE_STALE, s(5));
        assert_eq!(stale_step(Duration::from_millis(4_999), 0), None);
        assert_eq!(stale_step(s(5), 0), Some(Stale::Repaint));
        // Once repainted, nothing until a second timeout has passed, then a reset per timeout.
        assert_eq!(stale_step(s(7), 1), None);
        assert_eq!(stale_step(s(10), 1), Some(Stale::Reset));
        assert_eq!(stale_step(s(12), 2), None);
        assert_eq!(stale_step(s(15), 2), Some(Stale::Reset));
    }

    #[test]
    fn window_shares_crop_to_the_client_area_on_even_sides() {
        // A 1000x700 frame at (100, 50); the client area starts 8 px in and 31 px down and is 984x661.
        let crop = client_crop((100, 50, 1100, 750), (108, 81), (984, 661), (1000, 700)).unwrap();
        assert_eq!(
            crop,
            Crop {
                x: 8,
                y: 31,
                width: 984,
                height: 660
            }
        );
        // A client area larger than the delivered content is clamped to it.
        let crop = client_crop((0, 0, 800, 600), (0, 30), (800, 600), (800, 600)).unwrap();
        assert_eq!((crop.width, crop.height), (800, 570));
        // A client area with no size (minimized) or outside the frame keeps the whole frame.
        // A borderless client area reaching past the frame keeps the part inside it.
        let crop = client_crop((0, 0, 800, 600), (-1, -1), (802, 602), (800, 600)).unwrap();
        assert_eq!((crop.x, crop.y, crop.width, crop.height), (0, 0, 800, 600));
        assert_eq!(
            client_crop((0, 0, 800, 600), (0, 0), (0, 0), (800, 600)),
            None
        );
        assert_eq!(
            client_crop((0, 0, 800, 600), (900, 0), (10, 10), (800, 600)),
            None
        );
    }

    #[test]
    fn closed_or_destroyed_window_handle_is_not_alive() {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
        };
        use windows::core::PCWSTR;

        assert!(!window_handle_exists(0));
        assert!(!window_handle_exists(0x00FF_FFFF));

        let class: [u16; 7] = [
            b'S' as u16,
            b'T' as u16,
            b'A' as u16,
            b'T' as u16,
            b'I' as u16,
            b'C' as u16,
            0,
        ];
        // SAFETY: creates and destroys a message-only STATIC window with valid null-terminated UTF-16 class name.
        unsafe {
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
            .expect("message-only test window");
            let raw = hwnd.0 as usize as u64;
            assert!(window_handle_exists(raw));
            let _ = DestroyWindow(HWND(raw as usize as _));
            assert!(!window_handle_exists(raw));
        }
    }

    /// Use an offscreen window on the composited desktop. Other desktops
    /// cannot create WGC sessions. Paint exactly once before capture begins.
    #[test]
    #[ignore = "requires WGC and a desktop, captures only the test's own window"]
    fn a_still_window_keeps_its_opening_picture_until_delivery_begins() {
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetSystemMetrics, LWA_ALPHA, SM_CXVIRTUALSCREEN,
            SM_XVIRTUALSCREEN, SetLayeredWindowAttributes, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
        };
        struct TestWindow(HWND);
        impl Drop for TestWindow {
            fn drop(&mut self) {
                // SAFETY: this thread owns the window and destroys it only once.
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        // Keep the synthetic window outside every connected display, on the
        // compositor's desktop. Do not take focus or cover a running app.
        // SAFETY: read-only queries of virtual desktop dimensions.
        let right =
            unsafe { GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXVIRTUALSCREEN) };
        // SAFETY: a system class with constant UTF-16 names. The owned
        // window stays alive until the capture has been dropped.
        let window = TestWindow(
            unsafe {
                CreateWindowExW(
                    WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                    windows::core::w!("STATIC"),
                    windows::core::w!("Gravecord capture test"),
                    WS_POPUP | WS_VISIBLE,
                    right + 128,
                    16,
                    400,
                    300,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("test window"),
        );
        // DWM can skip ordinary GDI surfaces outside the virtual screen.
        // A fully opaque layered window has a backing bitmap even there.
        // Paint it once and leave it unchanged while the encoder starts.
        use windows::Win32::Graphics::{
            Dwm::DwmFlush,
            Gdi::{GetDC, PatBlt, ReleaseDC, UpdateWindow, WHITENESS},
        };
        // SAFETY: only draw to our own window with its own device context,
        // and release it here on the thread that acquired it.
        unsafe {
            SetLayeredWindowAttributes(window.0, Default::default(), 255, LWA_ALPHA)
                .expect("opaque test bitmap");
            let _ = UpdateWindow(window.0);
            let dc = GetDC(Some(window.0));
            assert!(!dc.0.is_null());
            let painted = PatBlt(dc, 0, 0, 400, 300, WHITENESS);
            let _ = ReleaseDC(Some(window.0), dc);
            assert!(painted.as_bool());
            DwmFlush().expect("present the synthetic window");
        }
        assert!(!is_window_minimized_or_cloaked(window.0));
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let capture = Capture::prepare_with(
            Method::GraphicsCapture,
            StartParams {
                source: SourceId::Window(window.0.0 as usize as u64),
                cursor: false,
                fps: 30,
                policy: CapturePolicy::default(),
            },
            &AtomicBool::new(false),
            || true,
            move |frame| {
                let light = frame
                    .data
                    .chunks_exact(4)
                    .any(|px| px[0] > 128 && px[1] > 128 && px[2] > 128);
                let _ = send.try_send((frame.width, frame.height, light));
            },
            || {},
        )
        .expect("prepare test window");
        for _ in 0..15 {
            capture.pump_events();
            std::thread::sleep(Duration::from_millis(20));
        }
        let Backend::GraphicsCapture { counts, .. } = &capture.backend else {
            panic!("expected window capture")
        };
        assert_eq!(counts.callbacks.load(Ordering::Acquire), 0);
        assert!(receive.try_recv().is_err());
        capture.begin_frames().expect("start delivery");
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            capture.pump_events();
            if let Ok((w, h, light)) = receive.recv_timeout(Duration::from_millis(20)) {
                assert!(w > 0 && h > 0 && w <= 400 && h <= 300 && light);
                println!("window capture after warmup {w}x{h}");
                return;
            }
        }
        panic!(
            "no opening picture, callbacks={}, unavailable={}, read errors={}",
            counts.callbacks.load(Ordering::Relaxed),
            counts.unavailable.load(Ordering::Relaxed),
            counts.errors.load(Ordering::Relaxed)
        );
    }

    fn primary_display() -> SourceId {
        use windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY;
        // SAFETY: read-only monitor handle query returning the primary display.
        let monitor = unsafe { MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY) };
        SourceId::Display(monitor.0 as usize as u64)
    }

    /// The first frame of `method` on the primary display, with the capture that delivered it.
    fn first_frame(method: Method, cursor: bool) -> (Capture, Frame) {
        let (send, receive) = std::sync::mpsc::sync_channel::<Frame>(1);
        let cancel = AtomicBool::new(false);
        let capture = Capture::prepare_with(
            method,
            StartParams {
                source: primary_display(),
                cursor,
                fps: 30,
                policy: CapturePolicy::default(),
            },
            &cancel,
            || true,
            move |frame| {
                let _ = send.try_send(frame);
            },
            || {},
        )
        .expect("prepare capture");
        capture.begin_frames().expect("capture starts");
        let frame = receive
            .recv_timeout(Duration::from_secs(3))
            .expect("a first frame");
        (capture, frame)
    }

    /// A display duplicated through DXGI: no Windows Graphics Capture session, so no border, and a full-size picture
    /// with the pointer painted in.
    #[test]
    #[ignore = "duplicates the primary display"]
    fn a_duplicated_display_delivers_pictures_without_a_capture_session() {
        let (capture, frame) = first_frame(Method::Duplication, true);
        assert_eq!(capture.method(), Method::Duplication);
        assert_eq!(capture.border_required(), None);
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(
            frame.data.len(),
            frame.width as usize * frame.height as usize * 4
        );
        println!(
            "DUPLICATION_OK {}x{} build={}",
            frame.width,
            frame.height,
            duplication::os_build()
        );
    }

    /// A duplicated display also feeds the zero-copy NV12 path the hardware encoder reads.
    #[test]
    #[ignore = "duplicates the primary display"]
    fn a_duplicated_display_converts_to_nv12_on_the_gpu() {
        let (send, receive) = std::sync::mpsc::sync_channel::<Frame>(4);
        let cancel = AtomicBool::new(false);
        let capture = Capture::prepare_with(
            Method::Duplication,
            StartParams {
                source: primary_display(),
                cursor: true,
                fps: 30,
                policy: CapturePolicy::default(),
            },
            &cancel,
            || true,
            move |frame| {
                let _ = send.try_send(frame);
            },
            || {},
        )
        .expect("prepare capture");
        capture.begin_frames().expect("capture starts");
        assert_eq!(capture.method(), Method::Duplication);
        assert!(capture.set_gpu_output(Some((1280, 720))));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut gpu = None;
        while gpu.is_none() && Instant::now() < deadline {
            if let Ok(frame) = receive.recv_timeout(Duration::from_millis(500))
                && frame.gpu.is_some()
            {
                gpu = Some(frame);
            }
        }
        let frame = gpu.expect("an NV12 frame");
        let mut nv12 = Vec::new();
        capture
            .read_nv12_frame(frame.gpu.as_ref().expect("gpu frame"), &mut nv12)
            .expect("NV12 readback");
        assert_eq!(nv12.len(), 1280 * 720 * 3 / 2);
        drop(frame);
        println!("DUPLICATION_NV12_OK");
    }

    /// Windows Graphics Capture on a build with `IsBorderRequired` reads the property back as off.
    #[test]
    #[ignore = "captures the primary display"]
    fn a_graphics_capture_session_runs_without_its_border() {
        if !duplication::border_property_present() {
            println!("BORDER_SKIP: IsBorderRequired is not present on this build");
            return;
        }
        let (capture, _frame) = first_frame(Method::GraphicsCapture, false);
        assert_eq!(capture.method(), Method::GraphicsCapture);
        assert_eq!(capture.border_required(), Some(false));
        println!("BORDER_OFF build={}", duplication::os_build());
    }

    /// The first frames of the primary display: each one handed over is the picture that just arrived, so its
    /// arrival time is fresh when it is delivered.
    #[test]
    #[ignore = "captures the primary display"]
    fn delivered_frames_are_the_ones_that_just_arrived() {
        let display = super::super::sources()
            .unwrap()
            .into_iter()
            .find(|source| matches!(source.id, SourceId::Display(_)))
            .expect("a display");
        let (send, receive) = std::sync::mpsc::sync_channel::<(Instant, Instant)>(8);
        let cancel = AtomicBool::new(false);
        let _capture = Capture::start(
            display.id,
            false,
            60,
            &cancel,
            || true,
            move |frame| {
                let _ = send.try_send((frame.at, Instant::now()));
            },
            || {},
        )
        .unwrap();
        let (at, delivered) = receive
            .recv_timeout(Duration::from_secs(3))
            .expect("a first frame");
        // The first frame comes at once, not when a second one arrives.
        assert!(delivered.duration_since(at) < Duration::from_millis(100));
        // The read-back of each following frame, copy and map included, against a 60 fps frame interval.
        let mut waits: Vec<Duration> = (0..30)
            .filter_map(|_| receive.recv_timeout(Duration::from_secs(2)).ok())
            .map(|(at, delivered)| delivered.duration_since(at))
            .collect();
        waits.sort();
        if let (Some(median), Some(worst)) = (waits.get(waits.len() / 2), waits.last()) {
            println!(
                "{} frames: read-back median {median:?}, worst {worst:?}",
                waits.len()
            );
        }
    }

    #[test]
    fn hdr_tonemap_normalizes_sdr_white_rolls_off_highlights_and_preserves_hue() {
        assert_eq!(tonemap_scrgb_pixel(0.0, 0.0, 0.0, 2.5), [0, 0, 0]);
        assert_eq!(tonemap_scrgb_pixel(-0.2, f32::NAN, 0.0, 2.5), [0, 0, 0]);

        // Mid-gray (0.214 * sdr_white -> sRGB ~0.5 = 127)
        let mid = tonemap_scrgb_pixel(2.5 * 0.214, 2.5 * 0.214, 2.5 * 0.214, 2.5);
        assert!(mid[0] >= 125 && mid[0] <= 129, "mid={mid:?}");

        // SDR white at configured white level (2.5 scRGB = 200 nits) stays bright
        let sdr_white = tonemap_scrgb_pixel(2.5, 2.5, 2.5, 2.5);
        assert!(
            sdr_white[0] >= 244 && sdr_white[0] < 255,
            "sdr_white={sdr_white:?}"
        );

        // Bright HDR highlights compress monotonically below/up to 255 without clipping below SDR white
        let hdr_4x = tonemap_scrgb_pixel(10.0, 10.0, 10.0, 2.5);
        let hdr_10x = tonemap_scrgb_pixel(25.0, 25.0, 25.0, 2.5);
        assert!(hdr_4x[0] > sdr_white[0] && hdr_4x[0] <= hdr_10x[0]);

        // Colored highlight preserves channel ordering
        let warm = tonemap_scrgb_pixel(8.0, 4.0, 1.0, 2.5);
        assert!(warm[0] > warm[1] && warm[1] > warm[2], "warm={warm:?}");

        // Non-finite scRGB inputs sanitize cleanly without collapsing +Inf highlights to black
        assert_eq!(
            tonemap_scrgb_pixel(f32::INFINITY, f32::INFINITY, f32::INFINITY, 2.5),
            [255, 255, 255]
        );
        assert_eq!(
            tonemap_scrgb_pixel(f32::NEG_INFINITY, f32::NAN, f32::NEG_INFINITY, 2.5),
            [0, 0, 0]
        );
        assert_eq!(
            tonemap_scrgb_pixel(f32::INFINITY, 0.0, f32::NAN, 2.5),
            [255, 0, 0]
        );
    }

    #[test]
    fn tonemap_hlsl_compiles_without_warnings_and_sanitizes_inf_nan_on_gpu() {
        const D3DCOMPILE_WARNINGS_ARE_ERRORS: u32 = 1 << 18;
        for (entry, target) in [
            (b"VSMain\0".as_slice(), b"vs_5_0\0".as_slice()),
            (b"PSMain\0".as_slice(), b"ps_5_0\0".as_slice()),
        ] {
            let mut code = None;
            let mut errors: Option<ID3DBlob> = None;
            // SAFETY: `TONEMAP_HLSL` is valid ASCII; entry/target are NUL-terminated.
            let res = unsafe {
                D3DCompile(
                    TONEMAP_HLSL.as_ptr().cast(),
                    TONEMAP_HLSL.len(),
                    PCSTR::null(),
                    None,
                    None,
                    PCSTR(entry.as_ptr()),
                    PCSTR(target.as_ptr()),
                    D3DCOMPILE_IEEE_STRICTNESS | D3DCOMPILE_WARNINGS_ARE_ERRORS,
                    0,
                    &mut code,
                    Some(&mut errors),
                )
            };
            let msg = errors.map(|blob| {
                // SAFETY: D3DCompile error blob contains ASCII diagnostic bytes.
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    )
                };
                String::from_utf8_lossy(bytes).into_owned()
            });
            assert!(
                res.is_ok() && code.is_some(),
                "D3DCompile failed for {}: res={res:?}, msg={msg:?}",
                String::from_utf8_lossy(entry)
            );
        }

        let Ok((device, context)) = create_device() else {
            return;
        };
        let mut tm = HdrTonemapper::new(&device).expect("create tonemapper");
        // IEEE 754 binary16 bit patterns: +Inf = 0x7C00, -Inf = 0xFC00, qNaN = 0x7E00, 1.0 = 0x3C00, 0.0 = 0x0000.
        const POS_INF: u16 = 0x7C00;
        const NEG_INF: u16 = 0xFC00;
        const QNAN: u16 = 0x7E00;
        const ONE: u16 = 0x3C00;
        const ZERO: u16 = 0x0000;
        let pixels: [[u16; 4]; 4] = [
            [POS_INF, POS_INF, POS_INF, ONE],
            [QNAN, QNAN, QNAN, ONE],
            [NEG_INF, NEG_INF, NEG_INF, ONE],
            [POS_INF, ZERO, QNAN, ONE],
        ];
        let src_desc = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: pixels.as_ptr().cast(),
            SysMemPitch: size_of_val(&pixels) as u32,
            SysMemSlicePitch: 0,
        };
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: 4,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        // SAFETY: local D3D11 textures initialized from stack pixel array; Map is balanced by Unmap.
        unsafe {
            let mut src_tex = None;
            device
                .CreateTexture2D(&src_desc, Some(&init), Some(&mut src_tex))
                .expect("create f16 src");
            let src_tex = src_tex.unwrap();
            let mut staging = None;
            device
                .CreateTexture2D(&staging_desc, None, Some(&mut staging))
                .expect("create staging");
            let staging = staging.unwrap();
            tm.tonemap_to_staging(
                &device,
                &context,
                &src_tex,
                Crop {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 1,
                },
                2.5,
                &staging,
            )
            .expect("tonemap_to_staging");
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .expect("map");
            let out = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), 16).to_vec();
            context.Unmap(&staging, 0);
            // Output format is B8G8R8A8_UNORM.
            assert_eq!(
                &out[0..4],
                &[255, 255, 255, 255],
                "+Inf should map to white"
            );
            assert_eq!(&out[4..8], &[0, 0, 0, 255], "NaN should map to black");
            assert_eq!(&out[8..12], &[0, 0, 0, 255], "-Inf should map to black");
            assert_eq!(
                &out[12..16],
                &[0, 0, 255, 255],
                "(+Inf, 0, NaN) should map to pure red (BGRA [0,0,255,255])"
            );
        }
    }

    #[test]
    fn transparent_black_transition_requires_zero_alpha_and_all_zero_pixels() {
        assert!(!is_transparent_black_transition(&[], 0, 0));
        assert!(!is_transparent_black_transition(&[0, 0, 0, 0], 2, 1));
        assert!(is_transparent_black_transition(&[0; 4], 1, 1));
        assert!(is_transparent_black_transition(&[0; 64 * 64 * 4], 64, 64));

        // Legitimate opaque black screen (0, 0, 0, 255) must NEVER be dropped.
        let mut opaque_black = vec![0u8; 64 * 64 * 4];
        for px in opaque_black.chunks_exact_mut(4) {
            px[3] = 255;
        }
        assert!(!is_transparent_black_transition(&opaque_black, 64, 64));

        // Single non-zero alpha off the 16x16 sampled grid must return false.
        let mut single_alpha = vec![0u8; 64 * 64 * 4];
        single_alpha[(3 * 64 + 5) * 4 + 3] = 1;
        assert!(!is_transparent_black_transition(&single_alpha, 64, 64));

        // Single non-zero colour channel at the last pixel must return false.
        let mut single_color = vec![0u8; 35 * 19 * 4];
        single_color[35 * 19 * 4 - 2] = 1;
        assert!(!is_transparent_black_transition(&single_color, 35, 19));
    }

    #[test]
    fn letterbox_rect_matches_aspect_preserving_centering() {
        assert_eq!(letterbox_rect(1920, 1080, 1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(letterbox_rect(2560, 1440, 1280, 720), (0, 0, 1280, 720));
        // 4:3 inside 16:9 -> centered pillarbox (80 px bars left and right).
        assert_eq!(letterbox_rect(480, 360, 640, 360), (80, 0, 480, 360));
        // 21:9 (2520x1080) inside 16:9 (1280x720) -> centered letterbox top/bottom.
        let (x, y, w, h) = letterbox_rect(2520, 1080, 1280, 720);
        assert_eq!((x, w), (0, 1280));
        assert!(y > 0 && h < 720 && y * 2 + h <= 720);
    }

    fn loaded_module(dll_name: &str) -> bool {
        unsafe extern "system" {
            fn GetModuleHandleW(lp_module_name: *const u16) -> *mut core::ffi::c_void;
        }
        let wide: Vec<u16> = dll_name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated UTF-16; `GetModuleHandleW` only inspects loaded modules in this process.
        unsafe { !GetModuleHandleW(wide.as_ptr()).is_null() }
    }

    fn sample_decoded_yuv(pic: &Picture, x: u32, y: u32) -> (u8, u8, u8) {
        let data = pic.materialize().expect("materialize decoded picture");
        let (w, h) = (pic.width as usize, pic.height as usize);
        let (px, py) = (x as usize, y as usize);
        let y_val = data[py * w + px];
        match pic.layout {
            Layout::Nv12 => {
                let uv_off = w * h + (py / 2) * w + (px & !1);
                (y_val, data[uv_off], data[uv_off + 1])
            }
            Layout::I420 => {
                let u_off = w * h + (py / 2) * (w / 2) + (px / 2);
                let v_off = w * h + (w * h) / 4 + (py / 2) * (w / 2) + (px / 2);
                (y_val, data[u_off], data[v_off])
            }
            other => panic!("unexpected decoded layout: {other:?}"),
        }
    }

    fn make_bgra_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        bgra: &[u8],
    ) -> ID3D11Texture2D {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: bgra.as_ptr().cast(),
            SysMemPitch: width * 4,
            SysMemSlicePitch: 0,
        };
        let mut tex = None;
        // SAFETY: `bgra` holds `width * height * 4` bytes matching `desc` and `SysMemPitch`.
        unsafe {
            device
                .CreateTexture2D(&desc, Some(&init), Some(&mut tex))
                .expect("create synthetic BGRA texture");
        }
        tex.expect("non-null BGRA texture")
    }

    #[test]
    fn gpu_nv12_hlsl_fallback_compiles_without_warnings_and_preserves_bt601_and_letterbox() {
        const D3DCOMPILE_WARNINGS_ARE_ERRORS: u32 = 1 << 18;
        for (entry, target) in [
            (b"VSMain\0".as_slice(), b"vs_5_0\0".as_slice()),
            (b"PSY\0".as_slice(), b"ps_5_0\0".as_slice()),
            (b"PSUV\0".as_slice(), b"ps_5_0\0".as_slice()),
        ] {
            compile_hlsl_source(NV12_HLSL, entry, target, D3DCOMPILE_WARNINGS_ARE_ERRORS)
                .unwrap_or_else(|e| {
                    panic!(
                        "NV12_HLSL failed for {}: {e}",
                        String::from_utf8_lossy(entry)
                    )
                });
        }
        let Ok((device, context)) = create_device() else {
            return;
        };
        let hlsl = HlslNv12Converter::new(&device).expect("init HlslNv12Converter");
        let mut pipeline = GpuNv12Pipeline {
            capture_id: 0,
            out_width: 640,
            out_height: 360,
            backend: Nv12Backend::Hlsl(hlsl),
            slots: Vec::with_capacity(MAX_NV12_SLOTS),
            share: None,
            same_device_sync: SameDeviceSlotSync::new(&device, &context),
        };
        // Solid pure red 480x360 BGRA -> pillarboxed into 640x360 (bars at x in 0..80 and 560..640).
        let mut bgra = vec![0u8; 480 * 360 * 4];
        for px in bgra.chunks_exact_mut(4) {
            px[2] = 255;
            px[3] = 255;
        }
        let src = make_bgra_texture(&device, 480, 360, &bgra);
        // SAFETY: local D3D11 textures owned by this test.
        let gpu = unsafe {
            pipeline
                .convert(
                    &device,
                    &context,
                    &src,
                    (480, 360),
                    Crop {
                        x: 0,
                        y: 0,
                        width: 480,
                        height: 360,
                    },
                )
                .expect("hlsl convert")
                .expect("nv12 slot")
        };
        assert_eq!(gpu.content_rect, (80, 0, 480, 360));
        let mut packed = Vec::new();
        // SAFETY: local NV12 texture belongs to `device`.
        unsafe {
            read_nv12_texture(&device, &context, gpu.texture(), 640, 360, &mut packed)
                .expect("readback nv12");
        }
        let pic = Picture::from_bytes(640, 360, Layout::Nv12, packed);
        let bar = sample_decoded_yuv(&pic, 20, 180);
        assert_eq!(bar, (16, 128, 128), "pillarbox bar should be studio black");
        let red = sample_decoded_yuv(&pic, 320, 180);
        assert!(
            red.0.abs_diff(82) <= 1 && red.1.abs_diff(90) <= 1 && red.2.abs_diff(240) <= 1,
            "expected BT.601 studio red ~(82, 90, 240), got {red:?}"
        );

        // HD (`height >= 720`) switches the HLSL fallback cleanly to BT.709 studio range: pure red ~(63, 102, 240).
        let hlsl_hd = HlslNv12Converter::new(&device).expect("init HlslNv12Converter HD");
        let mut hd_pipeline = GpuNv12Pipeline {
            capture_id: 0,
            out_width: 1280,
            out_height: 720,
            backend: Nv12Backend::Hlsl(hlsl_hd),
            slots: Vec::with_capacity(MAX_NV12_SLOTS),
            share: None,
            same_device_sync: SameDeviceSlotSync::new(&device, &context),
        };
        let gpu_hd = unsafe {
            hd_pipeline
                .convert(
                    &device,
                    &context,
                    &src,
                    (480, 360),
                    Crop {
                        x: 0,
                        y: 0,
                        width: 480,
                        height: 360,
                    },
                )
                .expect("hlsl hd convert")
                .expect("hd nv12 slot")
        };
        let mut packed_hd = Vec::new();
        unsafe {
            read_nv12_texture(
                &device,
                &context,
                gpu_hd.texture(),
                1280,
                720,
                &mut packed_hd,
            )
            .expect("readback hd nv12");
        }
        let pic_hd = Picture::from_bytes(1280, 720, Layout::Nv12, packed_hd);
        let red_hd = sample_decoded_yuv(&pic_hd, 640, 360);
        assert!(
            red_hd.0.abs_diff(63) <= 1
                && red_hd.1.abs_diff(102) <= 1
                && red_hd.2.abs_diff(240) <= 1,
            "expected BT.709 studio red ~(63, 102, 240), got {red_hd:?}"
        );
    }

    #[test]
    fn gpu_zero_copy_d3d11_nv12_encode_decode_roundtrip_and_letterbox() {
        let Ok((device, context)) = create_device() else {
            return;
        };
        let dxgi: IDXGIDevice = device.cast().expect("IDXGIDevice");
        let (adapter_luid, adapter_vendor) = adapter_identity(&dxgi);
        let Ok(mf_runtime) = crate::mfrt::Runtime::open() else {
            return;
        };
        // SAFETY: `mf_runtime` keeps Media Foundation alive past `manager` drop below.
        let manager = unsafe {
            let mut reset_token = 0u32;
            let mut mgr: Option<IMFDXGIDeviceManager> = None;
            if MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr).is_err() {
                return;
            }
            let Some(mgr) = mgr else {
                return;
            };
            if mgr.ResetDevice(&device, reset_token).is_err() {
                return;
            }
            mgr
        };
        let manager_raw = manager.as_raw() as usize;

        // 1) 1280x720 4-quadrant colour pattern: TL=red, TR=green, BL=blue, BR=white.
        let (w, h) = (1280u32, 720u32);
        let mut bgra_a = vec![0u8; (w * h * 4) as usize];
        let mut bgra_b = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                let px_a = match (x < w / 2, y < h / 2) {
                    (true, true) => [0, 0, 255, 255],       // red (BGRA)
                    (false, true) => [0, 255, 0, 255],      // green
                    (true, false) => [255, 0, 0, 255],      // blue
                    (false, false) => [255, 255, 255, 255], // white
                };
                // Shifted second pattern for delta + forced keyframe checks.
                let px_b = match (x < w / 2, y < h / 2) {
                    (true, true) => [255, 255, 255, 255],
                    (false, true) => [0, 0, 255, 255],
                    (true, false) => [0, 255, 0, 255],
                    (false, false) => [255, 0, 0, 255],
                };
                bgra_a[off..off + 4].copy_from_slice(&px_a);
                bgra_b[off..off + 4].copy_from_slice(&px_b);
            }
        }
        let tex_a = make_bgra_texture(&device, w, h, &bgra_a);
        let tex_b = make_bgra_texture(&device, w, h, &bgra_b);

        let cfg = crate::encode::Config {
            codec: crate::VideoCodec::H264,
            width: w,
            height: h,
            fps: 60,
            bitrate: 4_000_000,
            max_bytes: crate::h264::MAX_ACCESS_UNIT,
            profile: crate::encode::Profile::Main,
            content: crate::encode::Content::Screen,
        };
        let Ok(mut encoder) = crate::encode::Encoder::new_with_d3d11(
            cfg,
            Some(120),
            adapter_luid,
            adapter_vendor,
            Some(manager_raw),
        ) else {
            drop(manager);
            drop(mf_runtime);
            return;
        };
        if !encoder.uses_d3d11() {
            println!(
                "SKIP: hardware encoder did not advertise/accept D3D11 (backend={:?})",
                encoder.backend()
            );
            drop(encoder);
            drop(manager);
            drop(mf_runtime);
            return;
        }
        assert_eq!(
            encoder.d3d11_input_pool_stats(),
            Some((0, 0)),
            "input_pool must remain completely unallocated in GPU mode"
        );

        let mut pipeline = GpuNv12Pipeline::new(&device, &context, w, h).expect("GpuNv12Pipeline");
        let crop = Crop {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };
        let mut units = Vec::new();
        for idx in 0..8u64 {
            let src = if idx < 4 { &tex_a } else { &tex_b };
            // SAFETY: local D3D11 textures on the same multithread-protected device.
            let gpu = unsafe {
                let frame = pipeline
                    .convert(&device, &context, src, (w, h), crop)
                    .expect("gpu convert")
                    .expect("pooled nv12 slot");
                context.Flush();
                frame
            };
            let force_kf = idx == 0 || idx == 5;
            if let Some(out) = encoder
                .encode_d3d11_at(gpu.texture(), force_kf, Duration::from_millis(idx * 16))
                .expect("encode_d3d11_at")
            {
                units.push(out);
            }
            if idx == 0 {
                // Verify persistent VPE preview helper primes cleanly without blocking and returns a crisp red
                // top-left RGBA picture via its 2-slot `DO_NOT_WAIT` staging ring.
                let mut preview_vpe = None;
                let vpe = PreviewVpeState::ensure(
                    &mut preview_vpe,
                    &device,
                    &context,
                    (w, h),
                    (320, 180),
                )
                .expect("preview vpe init");
                // First call primes slot 0 and returns `Ok(None)` without blocking.
                let first = unsafe { vpe.step_nonblocking(&context, &gpu) }.expect("prime preview");
                assert!(first.is_none(), "initial prime must not block");
                let mut preview = None;
                // Seconds, not one frame: another program may be keeping the GPU busy.
                for _ in 0..1000 {
                    if let Some(pic) =
                        unsafe { vpe.step_nonblocking(&context, &gpu) }.expect("poll preview")
                    {
                        preview = Some(pic);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                let preview = preview.expect("vpe preview");
                assert_eq!(
                    (preview.width, preview.height, preview.layout),
                    (320, 180, Layout::Rgba)
                );
                let pbytes = preview.cpu_bytes().expect("preview bytes");
                let tl = (40 * 320 + 40) * 4;
                assert!(
                    pbytes[tl] > 200 && pbytes[tl + 1] < 40 && pbytes[tl + 2] < 40,
                    "expected red top-left in preview, got {:?}",
                    &pbytes[tl..tl + 4]
                );
            }
        }
        for _ in 0..8 {
            if let Some(out) = encoder.take_pending_output().expect("drain pending") {
                units.push(out);
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        assert_eq!(
            encoder.d3d11_input_pool_stats(),
            Some((0, 0)),
            "input_pool must still be empty after encoding frames in GPU mode"
        );
        let keyframes = units.iter().filter(|u| u.keyframe).count();
        let deltas = units.iter().filter(|u| !u.keyframe).count();
        assert!(
            keyframes >= 2 && deltas >= 1,
            "expected >=2 keyframes (initial + force_keyframe) and >=1 delta, got keyframes={keyframes}, deltas={deltas}, total={}",
            units.len()
        );

        let mut decoder = crate::decode::Decoder::new().expect("Decoder::new");
        let mut decoded_first = None;
        for unit in &units {
            if let Ok(Some(pic)) = decoder.decode(&unit.data) {
                decoded_first = Some(pic);
                break;
            }
        }
        let pic = decoded_first.expect("decoded keyframe from D3D11 encoder");
        assert_eq!((pic.width, pic.height), (w, h));
        // Sample inside each quadrant of pattern A (1280x720 -> BT.709 studio range): red, green, blue, white.
        let tl = sample_decoded_yuv(&pic, w / 4, h / 4);
        let tr = sample_decoded_yuv(&pic, 3 * w / 4, h / 4);
        let bl = sample_decoded_yuv(&pic, w / 4, 3 * h / 4);
        let br = sample_decoded_yuv(&pic, 3 * w / 4, 3 * h / 4);
        assert!(
            tl.0.abs_diff(63) <= 12 && tl.1.abs_diff(102) <= 15 && tl.2 > 215,
            "red quadrant mismatch (BT.709 ~63,102,240): {tl:?}"
        );
        assert!(
            tr.0.abs_diff(173) <= 15 && tr.1 < 65 && tr.2 < 50,
            "green quadrant mismatch (BT.709 ~173,42,26): {tr:?}"
        );
        assert!(
            bl.0.abs_diff(32) <= 12 && bl.1 > 215 && bl.2 < 135,
            "blue quadrant mismatch (BT.709 ~32,240,118): {bl:?}"
        );
        assert!(
            br.0 >= 225 && br.1.abs_diff(128) <= 6 && br.2.abs_diff(128) <= 6,
            "white quadrant mismatch: {br:?}"
        );
        let amd_loaded = loaded_module("amdh264enc64.dll");
        let nvd3d9_loaded = loaded_module("nvd3dumx.dll");
        println!(
            "D3D11_GPU_ENCODE_OK backend={:?} uses_d3d11=true units={} keyframes={} deltas={} \
             red={tl:?} green={tr:?} blue={bl:?} white={br:?} amdh264enc64_loaded={amd_loaded} \
             nvd3dumx_loaded={nvd3d9_loaded} slots_allocated={}",
            encoder.backend(),
            units.len(),
            keyframes,
            deltas,
            pipeline.slots.len()
        );
        // Drop encoder strictly before pipeline, device manager, and MF runtime.
        drop(encoder);
        drop(pipeline);

        // 2) Non-16:9 480x360 -> 640x360 pillarbox round-trip check.
        let mut box_bgra = vec![0u8; 480 * 360 * 4];
        for px in box_bgra.chunks_exact_mut(4) {
            px[0] = 255; // blue
            px[1] = 255; // green -> cyan
            px[2] = 0;
            px[3] = 255;
        }
        let box_tex = make_bgra_texture(&device, 480, 360, &box_bgra);
        let mut lb_pipeline = GpuNv12Pipeline::new(&device, &context, 640, 360).expect("lb pipe");
        let lb_cfg = crate::encode::Config {
            codec: crate::VideoCodec::H264,
            width: 640,
            height: 360,
            fps: 30,
            bitrate: 1_500_000,
            max_bytes: crate::h264::MAX_ACCESS_UNIT,
            profile: crate::encode::Profile::Main,
            content: crate::encode::Content::Screen,
        };
        let mut lb_enc = crate::encode::Encoder::new_with_d3d11(
            lb_cfg,
            Some(30),
            adapter_luid,
            adapter_vendor,
            Some(manager_raw),
        )
        .expect("lb encoder");
        assert!(lb_enc.uses_d3d11());
        let mut lb_units = Vec::new();
        for idx in 0..4u64 {
            // SAFETY: local textures on `device`.
            let gpu = unsafe {
                let f = lb_pipeline
                    .convert(
                        &device,
                        &context,
                        &box_tex,
                        (480, 360),
                        Crop {
                            x: 0,
                            y: 0,
                            width: 480,
                            height: 360,
                        },
                    )
                    .expect("lb convert")
                    .expect("lb slot");
                context.Flush();
                f
            };
            assert_eq!(gpu.content_rect, (80, 0, 480, 360));
            if let Some(out) = lb_enc
                .encode_d3d11_at(gpu.texture(), idx == 0, Duration::from_millis(idx * 33))
                .expect("lb encode")
            {
                lb_units.push(out);
            }
        }
        let mut lb_dec = crate::decode::Decoder::new().expect("lb decoder");
        let mut lb_pic = None;
        for u in &lb_units {
            if let Ok(Some(p)) = lb_dec.decode(&u.data) {
                lb_pic = Some(p);
                break;
            }
        }
        let lb_pic = lb_pic.expect("decoded letterboxed frame");
        assert_eq!((lb_pic.width, lb_pic.height), (640, 360));
        let left_bar = sample_decoded_yuv(&lb_pic, 20, 180);
        let right_bar = sample_decoded_yuv(&lb_pic, 620, 180);
        let center = sample_decoded_yuv(&lb_pic, 320, 180);
        assert!(
            left_bar.0.abs_diff(16) <= 6
                && left_bar.1.abs_diff(128) <= 6
                && left_bar.2.abs_diff(128) <= 6,
            "left pillarbox bar not studio black (~16, 128, 128): {left_bar:?}"
        );
        assert!(
            right_bar.0.abs_diff(16) <= 6
                && right_bar.1.abs_diff(128) <= 6
                && right_bar.2.abs_diff(128) <= 6,
            "right pillarbox bar not studio black (~16, 128, 128): {right_bar:?}"
        );
        assert!(
            center.0 > 150 && center.1 > 150 && center.2 < 60,
            "center cyan mismatch: {center:?}"
        );
        println!(
            "D3D11_LETTERBOX_OK left_bar={left_bar:?} center_cyan={center:?} right_bar={right_bar:?}"
        );

        drop(lb_enc);
        drop(lb_pipeline);
        drop(manager);
        // SAFETY: clean GPU context teardown matching `Capture::drop`.
        unsafe {
            context.ClearState();
            context.Flush();
            if let Ok(dxgi3) = device.cast::<IDXGIDevice3>() {
                dxgi3.Trim();
            }
        }
        drop(mf_runtime);
    }

    #[test]
    fn create_device_uses_default_gpu_thread_priority_and_vpiv_cache_reuses_and_clears() {
        let Ok((device, context)) = create_device() else {
            return;
        };
        let dxgi: IDXGIDevice = device.cast().expect("IDXGIDevice");
        // SAFETY: read-only DXGI thread priority query on live device.
        let priority = unsafe { dxgi.GetGPUThreadPriority() };
        println!("GPU_THREAD_PRIORITY={priority:?}");
        if let Ok(prio) = priority {
            assert_eq!(
                prio, 0,
                "capture device must stay at default DXGI GPU priority 0 to avoid WDDM priority inversion with DWM"
            );
        }

        let mut pipeline = GpuNv12Pipeline::new(&device, &context, 320, 180).expect("pipeline");
        if !matches!(pipeline.backend, Nv12Backend::VideoProc(_)) {
            return;
        }
        let pixels = vec![255u8; 320 * 180 * 4];
        let textures: Vec<ID3D11Texture2D> = (0..5)
            .map(|_| make_bgra_texture(&device, 320, 180, &pixels))
            .collect();
        let crop = Crop {
            x: 0,
            y: 0,
            width: 320,
            height: 180,
        };
        let cache_len = |p: &GpuNv12Pipeline| match &p.backend {
            Nv12Backend::VideoProc(vpe) => vpe.input_views.len(),
            Nv12Backend::Hlsl(_) => 0,
        };
        // Converting the same texture repeatedly caches exactly one input view.
        for _ in 0..3 {
            // SAFETY: local D3D11 textures on `device`.
            let _frame = unsafe {
                pipeline
                    .convert(&device, &context, &textures[0], (320, 180), crop)
                    .expect("convert")
                    .expect("slot")
            };
        }
        if matches!(pipeline.backend, Nv12Backend::VideoProc(_)) {
            assert_eq!(cache_len(&pipeline), 1);
            // Rotating through 5 distinct textures caps the cache at `MAX_VPIV_CACHE` (4).
            for tex in &textures {
                // SAFETY: local D3D11 textures on `device`.
                let _frame = unsafe {
                    pipeline
                        .convert(&device, &context, tex, (320, 180), crop)
                        .expect("convert")
                        .expect("slot")
                };
            }
            assert_eq!(cache_len(&pipeline), MAX_VPIV_CACHE);
            // Explicit clear drops every cached input view (matching pre-`pool.Recreate` / teardown).
            pipeline.clear_input_views();
            assert_eq!(cache_len(&pipeline), 0);
            // Source size change rebuilds the processor and clears views from the old generation.
            // SAFETY: local D3D11 textures on `device`.
            let _frame = unsafe {
                pipeline
                    .convert(&device, &context, &textures[0], (320, 180), crop)
                    .expect("convert")
                    .expect("slot")
            };
            assert_eq!(cache_len(&pipeline), 1);
            let big_pixels = vec![255u8; 640 * 360 * 4];
            let big_tex = make_bgra_texture(&device, 640, 360, &big_pixels);
            // SAFETY: local D3D11 textures on `device`.
            let _frame = unsafe {
                pipeline
                    .convert(
                        &device,
                        &context,
                        &big_tex,
                        (640, 360),
                        Crop {
                            x: 0,
                            y: 0,
                            width: 640,
                            height: 360,
                        },
                    )
                    .expect("convert resized")
                    .expect("slot")
            };
            assert_eq!(cache_len(&pipeline), 1);
        }
        // Pool exhaustion: holding all `MAX_NV12_SLOTS` reports no idle slot and `convert` returns `Ok(None)`.
        let mut held = Vec::new();
        for _ in 0..MAX_NV12_SLOTS {
            // SAFETY: local D3D11 textures on `device`.
            let frame = unsafe {
                pipeline
                    .convert(&device, &context, &textures[0], (320, 180), crop)
                    .expect("convert fill")
                    .expect("slot available")
            };
            held.push(frame);
        }
        assert!(!pipeline.has_idle_slot(&context));
        // SAFETY: local D3D11 textures on `device`.
        let skipped = unsafe {
            pipeline
                .convert(&device, &context, &textures[0], (320, 180), crop)
                .expect("convert exhausted")
        };
        assert!(skipped.is_none());
        drop(held);
        assert!(pipeline.has_idle_slot(&context));
    }

    #[test]
    fn staging_ring_state_double_buffers_and_skips_when_still_drawing() {
        let mut ring = StagingRingState::default();
        // Frame 0 primes slot 0; nothing is mapped immediately on the submission frame.
        assert_eq!(ring.free_slot(), Some(0));
        ring.mark_queued(0);
        assert_eq!(ring.ready_candidate(), None);

        // Frame 1 queues slot 1, making slot 0 eligible for non-blocking `DO_NOT_WAIT` map.
        assert_eq!(ring.free_slot(), Some(1));
        ring.mark_queued(1);
        assert_eq!(ring.free_slot(), None);
        assert_eq!(ring.ready_candidate(), Some(0));

        // Simulate `DXGI_ERROR_WAS_STILL_DRAWING`: slot 0 stays pending and no extra copy is queued.
        assert_eq!(ring.free_slot(), None);
        assert_eq!(ring.ready_candidate(), Some(0));

        // Once slot 0 completes and is consumed, slot 0 becomes free while slot 1 stays queued.
        ring.mark_consumed(0);
        assert_eq!(ring.free_slot(), Some(0));
        assert_eq!(ring.ready_candidate(), None);

        // Frame 2 queues slot 0, making slot 1 the oldest ready candidate (strict FIFO).
        ring.mark_queued(0);
        assert_eq!(ring.ready_candidate(), Some(1));
        ring.mark_consumed(1);
        ring.reset();
        assert_eq!(ring.free_slot(), Some(0));
        assert_eq!(ring.ready_candidate(), None);
    }

    #[test]
    fn pending_close_queue_preserves_fifo_order_and_enforces_cap() {
        let mut q = PendingCloseQueue::new(POOL_BUFFERS as usize);
        assert_eq!(POOL_BUFFERS, 4);
        assert_eq!(q.push_bounded(1), None);
        assert_eq!(q.push_bounded(2), None);
        assert_eq!(q.push_bounded(3), None);
        assert_eq!(q.push_bounded(4), None);
        assert_eq!(q.len(), 4);
        // Pushing past capacity evicts the oldest entry without blocking.
        assert_eq!(q.push_bounded(5), Some(1));
        assert_eq!(q.len(), 4);
        assert_eq!(q.pop_front(), Some(2));
        assert_eq!(q.drain_all(), vec![3, 4, 5]);
        assert!(q.is_empty());
    }

    #[test]
    #[ignore = "exercises separate capture/encode ID3D11Devices, shared NT NV12 slots, and dual fences on real GPU"]
    fn separate_capture_and_encode_devices_share_nt_nv12_with_dual_fences() {
        exercise_shared_nv12(false, (640, 360));
    }

    #[test]
    #[ignore = "requires hardware H.264, HEVC and two D3D11 devices, uses only synthetic textures"]
    fn codec_switches_and_converter_recovery_preserve_gpu_input() {
        exercise_shared_nv12(true, (1920, 1044));
    }

    #[test]
    #[ignore = "requires hardware H.264 at 2560x1420 and two D3D11 devices, uses only synthetic textures"]
    fn changing_quality_releases_and_reopens_the_encoder_on_a_fresh_thread() {
        // Actual dimensions from #251, including the source and its rounded 1080p fit.
        for size in [(1920, 1064), (2560, 1420), (1920, 1064)] {
            std::thread::spawn(move || exercise_shared_nv12(false, size))
                .join()
                .expect("capture thread shut down");
        }
    }

    fn exercise_shared_nv12(switch_codecs: bool, (w, h): (u32, u32)) {
        let (cap_device, cap_context) = create_device().expect("capture create_device");
        let cap_dxgi: IDXGIDevice = cap_device.cast().expect("IDXGIDevice");
        let (adapter_luid, adapter_vendor) = adapter_identity(&cap_dxgi);
        let prio = unsafe { cap_dxgi.GetGPUThreadPriority() }.expect("priority");
        assert_eq!(prio, 0, "capture device priority must be 0");

        let mut bridge = EncodeBridge::try_create(&cap_device, &cap_context, adapter_luid)
            .expect("EncodeBridge::try_create should succeed on WDDM 2.x hardware GPU");
        assert_ne!(
            cap_device.as_raw(),
            bridge.encode_device.as_raw(),
            "encode device must be distinct from capture device"
        );
        let enc_dxgi: IDXGIDevice = bridge.encode_device.cast().expect("encode IDXGIDevice");
        let enc_prio = unsafe { enc_dxgi.GetGPUThreadPriority() }.expect("encode priority");
        assert_eq!(enc_prio, 0, "encode device priority must be 0");

        let mf_runtime = crate::mfrt::Runtime::open().expect("MF runtime");
        // SAFETY: `mf_runtime` stays alive past `manager` drop below.
        let manager = unsafe {
            let mut reset_token = 0u32;
            let mut mgr: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr)
                .expect("MFCreateDXGIDeviceManager");
            let mgr = mgr.expect("manager non-null");
            mgr.ResetDevice(&bridge.encode_device, reset_token)
                .expect("ResetDevice(encode_device)");
            mgr
        };
        let manager_raw = manager.as_raw() as usize;

        let mut red_bgra = vec![0u8; (w * h * 4) as usize];
        let mut blue_bgra = vec![0u8; (w * h * 4) as usize];
        for px in red_bgra.chunks_exact_mut(4) {
            px.copy_from_slice(&[0, 0, 255, 255]);
        }
        for px in blue_bgra.chunks_exact_mut(4) {
            px.copy_from_slice(&[255, 0, 0, 255]);
        }
        let tex_red = make_bgra_texture(&cap_device, w, h, &red_bgra);
        let tex_blue = make_bgra_texture(&cap_device, w, h, &blue_bgra);

        let share_sync = bridge.capture_sync(&cap_context).expect("capture_sync");
        let mut pipeline =
            GpuNv12Pipeline::new_with_share(&cap_device, &cap_context, w, h, Some(share_sync))
                .expect("shared GpuNv12Pipeline");

        let cfg = crate::encode::Config {
            codec: crate::VideoCodec::H264,
            width: w,
            height: h,
            fps: 60,
            bitrate: 3_000_000,
            max_bytes: crate::h264::MAX_ACCESS_UNIT,
            profile: crate::encode::Profile::Main,
            content: crate::encode::Content::Screen,
        };
        let crop = Crop {
            x: 0,
            y: 0,
            width: w,
            height: h,
        };
        if switch_codecs {
            // Reuse one capture pool for H.264 -> HEVC -> H.264. Then
            // rebuild the converter on the same fence, as after a fallback.
            use crate::VideoCodec::{H264, Hevc};
            let mut previous_ready = 0;
            for (phase, codec) in [H264, Hevc, H264, Hevc].into_iter().enumerate() {
                if phase == 3 {
                    let share = bridge.capture_sync(&cap_context).expect("capture sync");
                    pipeline = GpuNv12Pipeline::new_with_share(
                        &cap_device,
                        &cap_context,
                        w,
                        h,
                        Some(share),
                    )
                    .expect("rebuilt converter");
                }
                let mut encoder = crate::encode::Encoder::new_with_d3d11(
                    crate::encode::Config { codec, ..cfg },
                    Some(120),
                    adapter_luid,
                    adapter_vendor,
                    Some(manager_raw),
                )
                .expect("open hardware codec");
                assert!(encoder.uses_d3d11(), "{codec:?} requires GPU input");
                let mut out = Vec::new();
                let began = std::time::Instant::now();
                for idx in 0..12u64 {
                    bridge.poll_releases();
                    let src = if idx < 6 { &tex_red } else { &tex_blue };
                    let deadline = std::time::Instant::now() + Duration::from_secs(2);
                    let gpu = loop {
                        // SAFETY: synthetic BGRA textures and the context share cap_device.
                        let frame = unsafe {
                            pipeline.convert(&cap_device, &cap_context, src, (w, h), crop)
                        }
                        .expect("NV12 conversion");
                        if let Some(frame) = frame {
                            // SAFETY: signal on the same capture context and submit immediately.
                            unsafe {
                                pipeline.signal_ready_for_encode(&frame);
                                cap_context.Flush();
                            }
                            break frame;
                        }
                        assert!(std::time::Instant::now() < deadline, "NV12 pool stalled");
                        std::thread::sleep(Duration::from_millis(1));
                        bridge.poll_releases();
                    };
                    let ready = gpu.ready_value();
                    assert!(
                        ready > previous_ready,
                        "ready fence regressed {previous_ready} -> {ready}"
                    );
                    previous_ready = ready;
                    let enc_tex = bridge.stage_for_encode(&gpu);
                    let at = Duration::from_micros((phase as u64 * 12 + idx) * 16_667);
                    let unit = encoder
                        .encode_d3d11_at(&enc_tex, idx == 0, at)
                        .expect("encode");
                    bridge.mark_encoded(&gpu.slot);
                    out.extend(unit);
                }
                for _ in 0..100 {
                    if out.len() == 12 {
                        break;
                    }
                    out.extend(encoder.take_pending_output().expect("drain"));
                    bridge.poll_releases();
                    std::thread::sleep(Duration::from_millis(2));
                }
                assert!(encoder.uses_d3d11());
                assert_eq!(out.len(), 12, "{codec:?} pictures");
                assert!(out[0].keyframe, "{codec:?} must open on a keyframe");
                assert!(out.iter().all(|u| !u.data.is_empty()));
                let elapsed = began.elapsed();
                drop(encoder);
                assert!(out.windows(2).all(|units| units[0].at < units[1].at));
                let mut samples = Vec::new();
                let mut gpu_frames = 0;
                let opened = if phase < 2 {
                    crate::decode::LiveDecoder::new(codec)
                } else {
                    crate::decode::LiveDecoder::new_live_gpu(codec, adapter_luid)
                };
                match opened {
                    Ok(mut decoder) => {
                        if codec == Hevc {
                            // An IDR without an SPS must not open a decoder at a guessed size.
                            let irap = [0, 0, 0, 1, crate::hevc::NAL_IDR_W_RADL << 1, 1, 0xdd];
                            assert!(matches!(
                                decoder.decode(&irap),
                                Err(crate::decode::DecodeError::NeedKeyframe)
                            ));
                            assert!(decoder.needs_keyframe());
                        }
                        for unit in &out {
                            if let Some(picture) =
                                decoder.decode(&unit.data).expect("switch picture")
                            {
                                assert_eq!((picture.width, picture.height), (w, h));
                                gpu_frames += usize::from(picture.is_gpu());
                                samples.push(sample_decoded_yuv(&picture, w / 2, h / 2));
                            }
                        }
                        assert!(
                            samples.len() >= 8,
                            "{codec:?} decoded only {} pictures",
                            samples.len()
                        );
                        let first = samples[0];
                        let last = samples.last().unwrap();
                        assert!(
                            first.2 > 210 && last.1 > 210,
                            "{codec:?} red to blue: {samples:?}"
                        );
                    }
                    // The Windows HEVC decoder is optional even on a PC with an HEVC encoder.
                    Err(error)
                        if codec == Hevc && !crate::decode::probe_decode_capabilities().hevc =>
                    {
                        println!("HEVC decode unavailable: {error}");
                    }
                    Err(error) => panic!("cannot decode {codec:?}: {error}"),
                }
                println!(
                    "codec={codec:?} phase={phase} nv12={} ready={previous_ready} elapsed_ms={} decoded={} gpu_frames={gpu_frames}",
                    out.len(),
                    elapsed.as_millis(),
                    samples.len()
                );
            }
            return;
        }
        let mut encoder = crate::encode::Encoder::new_with_d3d11(
            cfg,
            Some(120),
            adapter_luid,
            adapter_vendor,
            Some(manager_raw),
        )
        .expect("Encoder::new_with_d3d11");
        assert!(
            encoder.uses_d3d11(),
            "hardware encoder must accept dedicated encode device manager"
        );

        let mut units = Vec::new();
        let mut reused_cycles = 0usize;
        for idx in 0..16u64 {
            let src = if idx < 8 { &tex_red } else { &tex_blue };
            // SAFETY: local D3D11 textures on `cap_device`.
            let gpu = loop {
                bridge.poll_releases();
                let maybe = unsafe {
                    pipeline
                        .convert(&cap_device, &cap_context, src, (w, h), crop)
                        .expect("shared convert")
                };
                if let Some(frame) = maybe {
                    unsafe {
                        pipeline.signal_ready_for_encode(&frame);
                        cap_context.Flush();
                    }
                    break frame;
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            assert_ne!(
                gpu.texture().as_raw(),
                gpu.encode_texture().as_raw(),
                "slot must expose distinct cross-device opened encode texture"
            );
            assert!(gpu.ready_value() > 0);
            if idx >= MAX_NV12_SLOTS as u64 {
                reused_cycles += 1;
            }
            let enc_tex = bridge.stage_for_encode(&gpu);
            if let Some(out) = encoder
                .encode_d3d11_at(
                    &enc_tex,
                    idx == 0 || idx == 8,
                    Duration::from_millis(idx * 16),
                )
                .expect("encode_d3d11_at on cross-device shared NT NV12")
            {
                units.push(out);
            }
            bridge.mark_encoded(&gpu.slot);
        }
        for _ in 0..10 {
            if let Some(out) = encoder.take_pending_output().expect("drain") {
                units.push(out);
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
            bridge.poll_releases();
        }
        let keyframes = units.iter().filter(|u| u.keyframe).count();
        assert!(
            units.len() == 16 && keyframes >= 2,
            "expected 16 units and >=2 keyframes, got {} units / {} keyframes",
            units.len(),
            keyframes
        );
        let mut decoder = crate::decode::Decoder::new().expect("decoder");
        let mut decoded = Vec::new();
        let (red_y, blue_y) = if crate::picture::is_hd_bt709(h) {
            (63, 32)
        } else {
            (82, 41)
        };
        for (ui, u) in units.iter().enumerate() {
            let pic = decoder
                .decode(&u.data)
                .expect("decode unit")
                .expect("decoded frame");
            assert_eq!((pic.width, pic.height), (w, h));
            let yuv = sample_decoded_yuv(&pic, w / 2, h / 2);
            if ui < 8 {
                assert!(
                    yuv.0.abs_diff(red_y) <= 12 && yuv.2 > 215,
                    "frame {ui} expected red, got {yuv:?} (cross-device fence race!)"
                );
            } else {
                assert!(
                    yuv.0.abs_diff(blue_y) <= 12 && yuv.1 > 215,
                    "frame {ui} expected blue, got {yuv:?} (cross-device fence race!)"
                );
            }
            decoded.push(yuv);
        }
        let red_yuv = decoded[0];
        let blue_yuv = decoded[15];
        println!(
            "SEPARATE_DEVICE_SHARED_NT_OK size={w}x{h} cap_prio={prio} enc_prio={enc_prio} shared_slots={} local_slots={} reused_cycles={reused_cycles} units={} keyframes={} red={red_yuv:?} blue={blue_yuv:?} ready_done={} release_done={}",
            pipeline.slots.len(),
            bridge.local_pool.len(),
            units.len(),
            keyframes,
            unsafe { bridge.capture_ready_fence.GetCompletedValue() },
            unsafe { bridge.capture_release_fence.GetCompletedValue() },
        );
        drop(encoder);
        drop(pipeline);
        drop(manager);
        bridge.trim();
        drop(bridge);
        unsafe {
            cap_context.ClearState();
            cap_context.Flush();
        }
        drop(mf_runtime);
    }

    #[test]
    #[ignore = "captures the primary monitor briefly via WGC without opening a window"]
    fn wgc_vpiv_cache_cycles_frame_pool_and_recreates_cleanly() {
        use windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTOPRIMARY;

        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            println!("WGC_SKIP: GraphicsCaptureSession unsupported");
            return;
        }
        // SAFETY: read-only monitor handle query returning the primary display.
        let hmon = unsafe { MonitorFromWindow(HWND::default(), MONITOR_DEFAULTTOPRIMARY) };
        if hmon.0.is_null() {
            println!("WGC_SKIP: no primary monitor");
            return;
        }
        let item = match create_item(SourceId::Display(hmon.0 as usize as u64)) {
            Ok(item) => item,
            Err(err) => {
                println!("WGC_SKIP: CreateForMonitor failed: {err}");
                return;
            }
        };
        let size = item.Size().expect("item size");
        let (device, context) = create_device().expect("create_device");
        let dxgi: IDXGIDevice = device.cast().expect("IDXGIDevice");
        // SAFETY: `dxgi` is a live DXGI device on `device`.
        let d3d: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .and_then(|insp| insp.cast())
            .expect("IDirect3DDevice");
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &d3d,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            POOL_BUFFERS,
            size,
        )
        .expect("CreateFreeThreaded");
        let session = pool
            .CreateCaptureSession(&item)
            .expect("CreateCaptureSession");
        if session.SetIsBorderRequired(false).is_err() {
            println!("WGC_SKIP: SetIsBorderRequired(false) unsupported");
            let _ = session.Close();
            let _ = pool.Close();
            return;
        }
        let mut pipeline = GpuNv12Pipeline::new(&device, &context, 1280, 720).expect("pipeline");
        let is_vpe = matches!(pipeline.backend, Nv12Backend::VideoProc(_));
        session.StartCapture().expect("StartCapture");

        let mut converted = 0usize;
        let mut unique_ptrs = std::collections::HashSet::new();
        let mut cache_hits = 0usize;
        let deadline = Instant::now() + Duration::from_secs(3);
        while converted < 12 && Instant::now() < deadline {
            let Ok(raw_frame) = pool.TryGetNextFrame() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            let mut frame = ClosingFrame(Some(raw_frame));
            let surface = frame.as_ref().unwrap().Surface().expect("surface");
            let access: IDirect3DDxgiInterfaceAccess = surface.cast().expect("access");
            // SAFETY: WGC texture belongs to `device` and `frame` closes after `Flush`.
            unsafe {
                let tex: ID3D11Texture2D = access.GetInterface().expect("tex");
                let raw = tex.as_raw() as usize;
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut desc);
                let crop = Crop {
                    x: 0,
                    y: 0,
                    width: (size.Width as u32).min(desc.Width),
                    height: (size.Height as u32).min(desc.Height),
                };
                let seen_before = !unique_ptrs.insert(raw);
                if seen_before {
                    cache_hits += 1;
                }
                let gpu = pipeline
                    .convert(&device, &context, &tex, (desc.Width, desc.Height), crop)
                    .expect("vpe convert")
                    .expect("nv12 slot");
                context.Flush();
                drop(gpu);
                drop(tex);
                drop(access);
                drop(surface);
                frame.close_now();
            }
            converted += 1;
        }
        let cache_len_before = match &pipeline.backend {
            Nv12Backend::VideoProc(vpe) => vpe.input_views.len(),
            Nv12Backend::Hlsl(_) => 0,
        };
        pipeline.clear_input_views();
        let recreate_res = pool.Recreate(
            &d3d,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            POOL_BUFFERS,
            size,
        );
        let mut post_recreate = 0usize;
        let post_deadline = Instant::now() + Duration::from_secs(2);
        while post_recreate < 4 && Instant::now() < post_deadline {
            let Ok(raw_frame) = pool.TryGetNextFrame() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            let mut frame = ClosingFrame(Some(raw_frame));
            let surface = frame.as_ref().unwrap().Surface().expect("surface");
            let access: IDirect3DDxgiInterfaceAccess = surface.cast().expect("access");
            // SAFETY: same as above.
            unsafe {
                let tex: ID3D11Texture2D = access.GetInterface().expect("tex");
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut desc);
                let crop = Crop {
                    x: 0,
                    y: 0,
                    width: (size.Width as u32).min(desc.Width),
                    height: (size.Height as u32).min(desc.Height),
                };
                let gpu = pipeline
                    .convert(&device, &context, &tex, (desc.Width, desc.Height), crop)
                    .expect("post-recreate convert")
                    .expect("post-recreate slot");
                context.Flush();
                drop(gpu);
                drop(tex);
                drop(access);
                drop(surface);
                frame.close_now();
            }
            post_recreate += 1;
        }
        pipeline.clear_input_views();
        let close_start = Instant::now();
        let _ = session.Close();
        let _ = pool.Close();
        let close_ms = close_start.elapsed().as_millis();
        drop(pipeline);
        // SAFETY: teardown cleanup matching `Capture::drop`.
        unsafe {
            context.ClearState();
            context.Flush();
        }
        println!(
            "WGC_VPIV_PROBE is_vpe={is_vpe} size={}x{} converted={converted} unique_ptrs={} \
             cache_hits={cache_hits} cache_len_before={cache_len_before} \
             recreate={recreate_res:?} post_recreate={post_recreate} close_ms={close_ms}",
            size.Width,
            size.Height,
            unique_ptrs.len()
        );
        assert!(
            recreate_res.is_ok(),
            "pool.Recreate failed: {recreate_res:?}"
        );
        assert!(converted >= 1, "expected at least 1 WGC frame");
        assert!(
            post_recreate >= 1,
            "expected at least 1 WGC frame after Recreate"
        );
    }

    #[test]
    fn display_presence_survives_monitor_handle_change_and_detects_unplug() {
        let display1: Vec<u16> = r"\\.\DISPLAY1".encode_utf16().collect();
        let display2: Vec<u16> = r"\\.\DISPLAY2".encode_utf16().collect();
        let active = [(200, display1.as_slice()), (201, display2.as_slice())];

        // Unchanged handle and device name: present.
        assert!(display_is_present(200, Some(&display1), &active));
        // Mode switch replaced HMONITOR 100 with 200 while \\.\DISPLAY1 stayed attached: present.
        assert!(display_is_present(100, Some(&display1), &active));
        // Display 2 unplugged (only display 1 left): absent.
        let only_primary = [(200, display1.as_slice())];
        assert!(!display_is_present(201, Some(&display2), &only_primary));
        // Old handle reused by another display while our device name is gone: absent.
        assert!(!display_is_present(200, Some(&display2), &only_primary));
        // Without a recorded device name, fall back to matching the original HMONITOR.
        assert!(display_is_present(200, None, &only_primary));
        assert!(!display_is_present(100, None, &only_primary));
    }

    #[test]
    fn choose_gdi_window_frame_checked_uses_pre_cursor_blackness() {
        // PrintWindow content was black (`pw_black = true`), even though a cursor was painted on top afterward:
        // must still try BitBlt and switch when BitBlt has real window pixels.
        let mut black_with_cursor = vec![0u8; 4 * 4 * 4];
        black_with_cursor[0..4].copy_from_slice(&[255, 255, 255, 255]);
        let green = [20u8, 220, 40, 255].repeat(16);
        let (sub, data, _, _, unused) =
            choose_gdi_window_frame_checked((black_with_cursor.clone(), 4, 4, true), || {
                Some((green.clone(), 4, 4, false))
            });
        assert_eq!(sub, WindowSubMethod::GdiBitBlt);
        assert_eq!(data, green);
        assert!(unused.is_some());

        // When BitBlt's pre-cursor content is also black, stay on PrintWindow (cursor still preserved on frame).
        let (sub, data, _, _, unused) =
            choose_gdi_window_frame_checked((black_with_cursor.clone(), 4, 4, true), || {
                Some((black_with_cursor.clone(), 4, 4, true))
            });
        assert_eq!(sub, WindowSubMethod::GdiPrintWindow);
        assert_eq!(data, black_with_cursor);
        assert!(unused.is_some());
    }

    #[test]
    fn gpu_black_sampler_classifies_black_cursor_dark_and_real_nv12_frames() {
        let Ok((device, context)) = create_device() else {
            return;
        };
        let (src_w, src_h) = (640u32, 360u32);
        let mut pipeline = GpuNv12Pipeline::new(&device, &context, src_w, src_h)
            .expect("create GPU NV12 pipeline");
        pipeline.set_capture_id(1);
        let crop = Crop {
            x: 0,
            y: 0,
            width: src_w,
            height: src_h,
        };
        let make_frame = |pipeline: &mut GpuNv12Pipeline, bgra: &[u8]| -> GpuFrame {
            let tex = make_bgra_texture(&device, src_w, src_h, bgra);
            // SAFETY: synthetic BGRA texture on the same test device.
            let gpu = unsafe {
                pipeline
                    .convert(&device, &context, &tex, (src_w, src_h), crop)
                    .expect("convert BGRA to NV12")
                    .expect("idle NV12 slot")
            };
            // SAFETY: flush before sampling.
            unsafe {
                context.Flush();
            }
            gpu
        };
        let poll_until_ready = |sampler: &mut BlackSampleState, gpu: &GpuFrame| -> FrameClass {
            // SAFETY: test owns `device` and `context` exclusively.
            assert!(unsafe { sampler.queue(&device, &context, gpu, src_w, src_h) });
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                // SAFETY: non-blocking poll on test device.
                if let Some(class) = unsafe { sampler.poll(&context) } {
                    return class;
                }
                assert!(Instant::now() < deadline, "GPU black sample timed out");
                std::thread::sleep(Duration::from_millis(2));
            }
        };

        let solid = |b: u8, g: u8, r: u8| -> Vec<u8> {
            let mut out = vec![0u8; (src_w * src_h * 4) as usize];
            for px in out.chunks_exact_mut(4) {
                px.copy_from_slice(&[b, g, r, 255]);
            }
            out
        };
        let pure_black = solid(0, 0, 0);
        let mut black_cursor = solid(0, 0, 0);
        for y in 160..192 {
            for x in 300..332 {
                let off = (y * src_w + x) as usize * 4;
                black_cursor[off..off + 4].copy_from_slice(&[255, 255, 255, 255]);
            }
        }
        let dark_gray = solid(12, 12, 12);
        let colored = solid(40, 180, 30);

        // Exercise both the primary VPE 64x36 path (if supported) and the 16x16 sparse NV12 fallback path.
        let mut samplers: Vec<BlackSampleState> = Vec::new();
        if let Ok(vpe) = BlackSampleState::create_vpe(&device, &context, (src_w, src_h)) {
            samplers.push(BlackSampleState {
                backend: vpe,
                pending: None,
            });
        }
        let grid = BlackSampleState::create_nv12_grid(&device).expect("create NV12 grid sampler");
        samplers.push(BlackSampleState {
            backend: grid,
            pending: None,
        });

        for mut sampler in samplers {
            let gpu = make_frame(&mut pipeline, &pure_black);
            assert_eq!(poll_until_ready(&mut sampler, &gpu), FrameClass::Black);
            drop(gpu);

            let gpu = make_frame(&mut pipeline, &black_cursor);
            let cursor_class = poll_until_ready(&mut sampler, &gpu);
            assert!(
                matches!(cursor_class, FrameClass::Black | FrameClass::BlackWithCursor),
                "expected black or black+cursor on GPU sample, got {cursor_class:?}"
            );
            drop(gpu);

            let gpu = make_frame(&mut pipeline, &dark_gray);
            assert_eq!(poll_until_ready(&mut sampler, &gpu), FrameClass::Real);
            drop(gpu);

            let gpu = make_frame(&mut pipeline, &colored);
            assert_eq!(poll_until_ready(&mut sampler, &gpu), FrameClass::Real);
            drop(gpu);
        }
    }
}
