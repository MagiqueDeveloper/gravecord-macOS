//! Shared, reference-counted D3D11 video device and `IMFDXGIDeviceManager` for Media Foundation VOD decoders.
//!
//! Instead of spinning up a fresh `ID3D11Device` per player/thumbnail (~10-25 MiB commit spike each), all concurrent
//! Windows VOD decoders share one multithread-protected hardware device while keeping small per-decoder staging
//! textures. When the last active decoder drops, the immediate context is cleared/flushed, `IDXGIDevice3::Trim()`
//! releases internal driver pools, and the device is torn down so zero GPU memory stays pinned while idle.
#![allow(unsafe_code)]

use crate::{Error, Result};
use std::sync::{
    Arc, Mutex, MutexGuard, OnceLock, Weak,
    atomic::{AtomicU64, Ordering},
};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1},
            Direct3D11::*,
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC},
                DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET, IDXGIDevice3,
            },
        },
        Media::MediaFoundation::{
            IMFDXGIBuffer, IMFDXGIDeviceManager, IMFSample, MFCreateDXGIDeviceManager,
        },
    },
    core::{HRESULT, Interface},
};

/// Upper bound on one decoded output frame buffer (fits 8K 4:2:0 NV12 with stride alignment).
pub(super) const MAX_OUTPUT_BYTES: usize = 64 * 1024 * 1024;

static NEXT_DEVICE_ID: AtomicU64 = AtomicU64::new(1);
static SHARED_POOL: OnceLock<Arc<DevicePool>> = OnceLock::new();

fn shared_pool() -> &'static Arc<DevicePool> {
    SHARED_POOL.get_or_init(|| Arc::new(DevicePool::new()))
}

struct DevicePool {
    slot: Mutex<Option<(u64, Weak<SharedDevice>)>>,
    #[cfg(test)]
    trims: AtomicU64,
}

impl DevicePool {
    fn new() -> Self {
        Self {
            slot: Mutex::new(None),
            #[cfg(test)]
            trims: AtomicU64::new(0),
        }
    }

    fn lock_slot(&self) -> MutexGuard<'_, Option<(u64, Weak<SharedDevice>)>> {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn acquire(self: &Arc<Self>) -> Result<Arc<SharedDevice>> {
        // Declared outside the mutex guard so dropping a stale last reference never re-enters `clear_if_id` while
        // `self.slot` is still locked.
        let mut _stale: Option<Arc<SharedDevice>> = None;
        let mut slot = self.lock_slot();
        if let Some((_, weak)) = slot.as_ref()
            && let Some(existing) = weak.upgrade()
        {
            // SAFETY: querying device removal status on a live free-threaded `ID3D11Device`.
            if unsafe { existing.device.GetDeviceRemovedReason() }.is_ok() {
                return Ok(existing);
            }
            tracing::debug!(
                device_id = existing.id,
                "discarding removed shared D3D11 video device"
            );
            _stale = Some(existing);
            *slot = None;
        }

        let created = Arc::new(SharedDevice::create(Arc::clone(self))?);
        *slot = Some((created.id, Arc::downgrade(&created)));
        Ok(created)
    }

    fn clear_if_id(&self, id: u64) {
        let mut slot = self.lock_slot();
        if slot.as_ref().is_some_and(|(slot_id, _)| *slot_id == id) {
            *slot = None;
        }
    }

    #[cfg(test)]
    fn active_count(&self) -> usize {
        let slot = self.lock_slot();
        slot.as_ref().map_or(0, |(_, weak)| weak.strong_count())
    }

    #[cfg(test)]
    fn has_cached_slot(&self) -> bool {
        self.lock_slot().is_some()
    }

    #[cfg(test)]
    fn trim_count(&self) -> u64 {
        self.trims.load(Ordering::Relaxed)
    }
}

// Field order: `manager` releases its reference to `device` before `context` and `device` drop.
struct SharedDevice {
    id: u64,
    manager: IMFDXGIDeviceManager,
    context: ID3D11DeviceContext,
    device: ID3D11Device,
    context_lock: Mutex<()>,
    pool: Arc<DevicePool>,
}

// SAFETY: every caller thread enters the COM MTA via `mfrt::Runtime::open()`; `ID3D11Device` and
// `ID3D11DeviceContext` are free-threaded with `ID3D11Multithread::SetMultithreadProtected(true)` and immediate
// context readbacks are serialized by `context_lock`; `IMFDXGIDeviceManager` is thread-safe by Media Foundation
// contract (its purpose is sharing one D3D11 device across threads).
unsafe impl Send for SharedDevice {}
unsafe impl Sync for SharedDevice {}

impl SharedDevice {
    fn create(pool: Arc<DevicePool>) -> Result<Self> {
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: out-pointers point to stack locals; flags request a hardware video-capable D3D11 device.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .map_err(|e| Error::unavailable(format!("D3D11 video device: {e}")))?;
        }
        let device = device.ok_or_else(|| Error::unavailable("D3D11 device was null"))?;
        let context = context.ok_or_else(|| Error::unavailable("D3D11 context was null"))?;
        // SAFETY: `ID3D11Multithread` enables the runtime critical section shared across D3D11 video threads and our
        // immediate-context readbacks (D3D11 equivalent of `ID3D10Multithread::SetMultithreadProtected`).
        unsafe {
            let mt = context
                .cast::<ID3D11Multithread>()
                .or_else(|_| device.cast::<ID3D11Multithread>())
                .map_err(|e| Error::unavailable(format!("D3D11 multithread protection: {e}")))?;
            let _ = mt.SetMultithreadProtected(true);
            let mut reset_token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut manager)
                .map_err(|e| Error::unavailable(format!("DXGI device manager: {e}")))?;
            let manager =
                manager.ok_or_else(|| Error::unavailable("DXGI device manager was null"))?;
            manager
                .ResetDevice(&device, reset_token)
                .map_err(|e| Error::unavailable(format!("DXGI ResetDevice: {e}")))?;
            Ok(Self {
                id: NEXT_DEVICE_ID.fetch_add(1, Ordering::Relaxed),
                manager,
                context,
                device,
                context_lock: Mutex::new(()),
                pool,
            })
        }
    }

    fn lock_context(&self) -> MutexGuard<'_, ()> {
        self.context_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for SharedDevice {
    fn drop(&mut self) {
        self.pool.clear_if_id(self.id);
        // SAFETY: last `Arc<SharedDevice>` is dropping while the caller's Media Foundation `Runtime` is still alive
        // and all transforms referencing `self.manager` have already been released.
        unsafe {
            if self.device.GetDeviceRemovedReason().is_ok() {
                self.context.ClearState();
                self.context.Flush();
                if let Ok(dxgi) = self.device.cast::<IDXGIDevice3>() {
                    dxgi.Trim();
                    #[cfg(test)]
                    self.pool.trims.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

/// Returns true when an HRESULT reports a lost or reset DXGI/D3D11 device.
pub(super) fn is_device_removed(code: HRESULT) -> bool {
    matches!(code, DXGI_ERROR_DEVICE_REMOVED | DXGI_ERROR_DEVICE_RESET)
}

// Field order: per-decoder staging texture drops before the shared D3D11 device handle so idle `Trim()` sees no
// lingering staging surface.
pub(super) struct D3d11Readback {
    staging: Option<(u32, u32, DXGI_FORMAT, ID3D11Texture2D)>,
    shared: Arc<SharedDevice>,
}

impl D3d11Readback {
    /// Acquires a handle to the shared D3D11 video device, creating one on demand.
    pub(super) fn open() -> Result<Self> {
        Self::open_in(shared_pool())
    }

    fn open_in(pool: &Arc<DevicePool>) -> Result<Self> {
        Ok(Self {
            staging: None,
            shared: pool.acquire()?,
        })
    }

    /// Raw `IMFDXGIDeviceManager` pointer value for `MFT_MESSAGE_SET_D3D_MANAGER`.
    pub(super) fn manager_raw(&self) -> usize {
        self.shared.manager.as_raw() as usize
    }

    /// Evicts the cached shared device if `code` or `GetDeviceRemovedReason` indicates a device loss/reset.
    pub(super) fn check_error(&mut self, code: HRESULT) {
        // SAFETY: querying device removal status on a live free-threaded `ID3D11Device`.
        let removed = is_device_removed(code)
            || unsafe { self.shared.device.GetDeviceRemovedReason() }.is_err();
        if removed {
            tracing::debug!(
                device_id = self.shared.id,
                hr = ?code,
                "D3D11 video device lost or reset; evicting shared handle"
            );
            self.staging = None;
            self.shared.pool.clear_if_id(self.shared.id);
        }
    }

    /// Reads back buffer 0 when `sample` wraps an `IMFDXGIBuffer` (`ID3D11Texture2D`), returning `Ok(None)` if the
    /// sample is already in CPU memory.
    pub(super) fn read_sample_texture<T>(
        &mut self,
        sample: &IMFSample,
        max_bytes: usize,
        read: impl FnOnce(&[u8], u32, u32, u32) -> Result<T>,
    ) -> Result<Option<T>> {
        // SAFETY: queries buffer 0 for `IMFDXGIBuffer`; takes ownership of the `AddRef`'d `ID3D11Texture2D`.
        let (texture, subresource) = unsafe {
            let Ok(buf) = sample.GetBufferByIndex(0) else {
                return Ok(None);
            };
            let Ok(dxgi_buf) = buf.cast::<IMFDXGIBuffer>() else {
                return Ok(None);
            };
            let Ok(subresource) = dxgi_buf.GetSubresourceIndex() else {
                return Ok(None);
            };
            let mut raw_tex = std::ptr::null_mut();
            if dxgi_buf
                .GetResource(&ID3D11Texture2D::IID, &mut raw_tex)
                .is_err()
                || raw_tex.is_null()
            {
                return Ok(None);
            }
            (ID3D11Texture2D::from_raw(raw_tex), subresource)
        };
        // SAFETY: `texture` is a valid D3D11 surface owned for the duration of this readback.
        unsafe { self.read_texture(&texture, subresource, max_bytes, read) }.map(Some)
    }

    unsafe fn read_texture<T>(
        &mut self,
        texture: &ID3D11Texture2D,
        subresource: u32,
        max_bytes: usize,
        read: impl FnOnce(&[u8], u32, u32, u32) -> Result<T>,
    ) -> Result<T> {
        // SAFETY: `texture` is a valid D3D11 surface from `IMFDXGIBuffer`; immediate-context calls are serialized with
        // `context_lock` in addition to `ID3D11Multithread`, and `Map` is always balanced by `Unmap`.
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            let pixels = (desc.Width as usize).checked_mul(desc.Height as usize);
            if desc.Width == 0
                || desc.Height == 0
                || pixels.is_none_or(|p| p > super::MAX_PICTURE_PIXELS)
            {
                return Err(Error::failed(
                    "D3D11 output surface has an unsupported size",
                ));
            }
            let need_new = match &self.staging {
                Some((w, h, fmt, _)) => {
                    *w != desc.Width || *h != desc.Height || *fmt != desc.Format
                }
                None => true,
            };
            if need_new {
                // Release the previous staging texture before allocating the replacement to avoid double peak commit.
                self.staging = None;
                let staging_desc = D3D11_TEXTURE2D_DESC {
                    Width: desc.Width,
                    Height: desc.Height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: desc.Format,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut tex = None;
                if let Err(err) =
                    self.shared
                        .device
                        .CreateTexture2D(&staging_desc, None, Some(&mut tex))
                {
                    self.check_error(err.code());
                    return Err(Error::failed(format!("D3D11 staging texture: {err}")));
                }
                let tex = tex.ok_or_else(|| Error::failed("D3D11 staging texture was null"))?;
                self.staging = Some((desc.Width, desc.Height, desc.Format, tex));
            }

            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            let map_result = {
                let (_, _, _, staging) = self
                    .staging
                    .as_ref()
                    .ok_or_else(|| Error::failed("missing staging texture"))?;
                let _ctx_guard = self.shared.lock_context();
                self.shared.context.CopySubresourceRegion(
                    staging,
                    0,
                    0,
                    0,
                    0,
                    texture,
                    subresource,
                    None,
                );
                self.shared
                    .context
                    .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            };
            if let Err(err) = map_result {
                self.check_error(err.code());
                return Err(Error::failed(format!("D3D11 map staging: {err}")));
            }

            struct UnmapGuard<'a> {
                shared: &'a SharedDevice,
                tex: &'a ID3D11Texture2D,
            }
            impl Drop for UnmapGuard<'_> {
                fn drop(&mut self) {
                    let _ctx_guard = self.shared.lock_context();
                    // SAFETY: balances `Map` above on the same staging texture.
                    unsafe {
                        self.shared.context.Unmap(self.tex, 0);
                    }
                }
            }
            let (_, _, _, staging) = self
                .staging
                .as_ref()
                .ok_or_else(|| Error::failed("missing staging texture"))?;
            let _unmap = UnmapGuard {
                shared: &self.shared,
                tex: staging,
            };
            if mapped.pData.is_null() {
                return Err(Error::failed("D3D11 mapped pointer was null"));
            }
            let row_pitch = mapped.RowPitch as usize;
            let tex_height = desc.Height as usize;
            let total_rows = tex_height.saturating_add(tex_height.div_ceil(2));
            let total_bytes = row_pitch
                .checked_mul(total_rows)
                .ok_or_else(|| Error::failed("D3D11 surface size overflow"))?;
            if total_bytes > max_bytes {
                return Err(Error::failed("D3D11 output surface too large"));
            }
            let bytes = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), total_bytes);
            read(bytes, desc.Width, desc.Height, mapped.RowPitch)
        }
    }

    #[cfg(test)]
    pub(super) fn device_id(&self) -> u64 {
        self.shared.id
    }

    #[cfg(test)]
    fn multithread_protected(&self) -> bool {
        // SAFETY: queries `ID3D11Multithread::GetMultithreadProtected` on a live context/device.
        unsafe {
            self.shared
                .context
                .cast::<ID3D11Multithread>()
                .or_else(|_| self.shared.device.cast::<ID3D11Multithread>())
                .is_ok_and(|mt| mt.GetMultithreadProtected().as_bool())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mfrt::Runtime;
    use windows::Win32::Foundation::E_FAIL;

    #[test]
    fn shared_device_reuses_handle_and_trims_when_last_drops() {
        let _runtime = Runtime::open().unwrap();
        let pool = Arc::new(DevicePool::new());
        assert_eq!(pool.active_count(), 0);
        assert!(!pool.has_cached_slot());
        assert_eq!(pool.trim_count(), 0);

        let Ok(first) = D3d11Readback::open_in(&pool) else {
            // Headless machines without a hardware D3D11 adapter cleanly skip hardware creation.
            return;
        };
        assert!(first.multithread_protected());
        let first_id = first.device_id();
        let first_mgr = first.manager_raw();
        assert_eq!(pool.active_count(), 1);
        assert!(pool.has_cached_slot());

        let second = D3d11Readback::open_in(&pool).unwrap();
        assert_eq!(second.device_id(), first_id);
        assert_eq!(second.manager_raw(), first_mgr);
        assert_eq!(pool.active_count(), 2);

        // Dropping one handle keeps the shared device alive without trimming.
        drop(first);
        assert_eq!(pool.active_count(), 1);
        assert_eq!(pool.trim_count(), 0);

        // Dropping the last handle clears the cache and calls `IDXGIDevice3::Trim()`.
        drop(second);
        assert_eq!(pool.active_count(), 0);
        assert!(!pool.has_cached_slot());
        assert_eq!(pool.trim_count(), 1);

        // Reopening after idle creates a fresh device rather than reusing a dead slot.
        let third = D3d11Readback::open_in(&pool).unwrap();
        assert_ne!(third.device_id(), first_id);
        assert_eq!(pool.active_count(), 1);
        drop(third);
        assert_eq!(pool.active_count(), 0);
        assert_eq!(pool.trim_count(), 2);
    }

    #[test]
    fn device_removed_evicts_only_matching_cached_device() {
        let _runtime = Runtime::open().unwrap();
        let pool = Arc::new(DevicePool::new());
        let Ok(mut first) = D3d11Readback::open_in(&pool) else {
            return;
        };
        let first_id = first.device_id();

        // Ordinary errors do not evict a healthy shared device.
        assert!(!is_device_removed(E_FAIL));
        assert!(is_device_removed(DXGI_ERROR_DEVICE_REMOVED));
        assert!(is_device_removed(DXGI_ERROR_DEVICE_RESET));
        first.check_error(E_FAIL);
        assert!(pool.has_cached_slot());
        assert_eq!(D3d11Readback::open_in(&pool).unwrap().device_id(), first_id);

        // Device-removed evicts the cached slot so the next open allocates a replacement device.
        first.check_error(DXGI_ERROR_DEVICE_REMOVED);
        assert!(!pool.has_cached_slot());

        let mut replacement = D3d11Readback::open_in(&pool).unwrap();
        let replacement_id = replacement.device_id();
        assert_ne!(replacement_id, first_id);
        assert!(pool.has_cached_slot());

        // Stale reset notification or drop from the old handle must NOT evict the newer replacement device.
        first.check_error(DXGI_ERROR_DEVICE_RESET);
        drop(first);
        assert!(pool.has_cached_slot());
        assert_eq!(
            D3d11Readback::open_in(&pool).unwrap().device_id(),
            replacement_id
        );

        replacement.check_error(DXGI_ERROR_DEVICE_RESET);
        assert!(!pool.has_cached_slot());
        drop(replacement);
    }

    #[test]
    fn shared_device_works_across_threads_and_trims_on_other_thread() {
        let pool = Arc::new(DevicePool::new());
        let runtime = Runtime::open().unwrap();
        let Ok(first) = D3d11Readback::open_in(&pool) else {
            return;
        };
        let first_id = first.device_id();
        let (tx, rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker_pool = Arc::clone(&pool);
        let handle = std::thread::spawn(move || {
            let _worker_rt = Runtime::open().unwrap();
            let second = D3d11Readback::open_in(&worker_pool).unwrap();
            assert_eq!(second.device_id(), first_id);
            assert_eq!(worker_pool.active_count(), 2);
            tx.send(()).unwrap();
            done_rx.recv().unwrap();
            // Worker now holds the sole remaining reference and performs the idle trim on drop.
            assert_eq!(worker_pool.active_count(), 1);
            drop(second);
        });
        rx.recv().unwrap();
        drop(first);
        drop(runtime);
        assert_eq!(pool.trim_count(), 0);
        done_tx.send(()).unwrap();
        handle.join().unwrap();
        assert_eq!(pool.active_count(), 0);
        assert!(!pool.has_cached_slot());
        assert_eq!(pool.trim_count(), 1);
    }

    #[test]
    fn max_output_bytes_covers_8k_nv12() {
        const {
            assert!(MAX_OUTPUT_BYTES == 64 * 1024 * 1024);
            assert!(7680 * 4320 * 3 / 2 <= MAX_OUTPUT_BYTES);
        }
    }
}
