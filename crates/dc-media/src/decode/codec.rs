//! The Windows decoder behind [`super::VodDecoder`] and [`super::LiveDecoder`] for every codec but H.264: Media
//! Foundation's transforms, and for HEVC also the graphics card's decoder driven directly (`hevc_d3d11.rs`), which
//! needs nothing from the Store.
//!
//! Files go to the card directly first, so they play the same with and without the extension; live video keeps to the
//! extension where it is installed. Either way the other one is the fallback.

use super::hevc_d3d11::{self, HevcDecoder};
use super::mf_codec::{self, MfCodecDecoder};
use super::{VideoCodec, VodConfig};
use crate::{Backend, Error, Picture, Result};

/// How a decoder was opened, for a second try with the other path.
#[derive(Clone)]
struct Options {
    config: VodConfig,
    gpu_output: bool,
    adapter_luid: Option<u64>,
    live: bool,
}

enum Path {
    MediaFoundation(MfCodecDecoder),
    Direct3d(Box<HevcDecoder>),
}

pub(super) struct CodecDecoder {
    path: Path,
    /// Set until the first picture of a [`Path::Direct3d`] decoder: Media Foundation takes over when it fails so
    /// early.
    untried: Option<Options>,
    last_pts: i64,
}

/// Whether anything on this PC decodes HEVC.
pub(super) fn probe_hevc() -> bool {
    media_foundation_allowed() && mf_codec::probe_decoder(VideoCodec::Hevc) || hevc_d3d11::probe()
}

fn media_foundation_allowed() -> bool {
    #[cfg(test)]
    return !test_switch::NO_MEDIA_FOUNDATION.get();
    #[cfg(not(test))]
    true
}

fn direct3d_allowed() -> bool {
    #[cfg(test)]
    return !test_switch::NO_DIRECT3D.get();
    #[cfg(not(test))]
    true
}

impl CodecDecoder {
    pub(super) fn open(config: &VodConfig) -> Result<Self> {
        Self::open_with_hardware(config, true)
    }

    pub(super) fn open_with_hardware(config: &VodConfig, prefer_d3d11: bool) -> Result<Self> {
        Self::open_with_options(config, prefer_d3d11, false, None, true)
    }

    /// Opens a decoder that runs on the CPU, without touching the shared D3D11 device.
    pub(super) fn open_cpu_only(config: &VodConfig) -> Result<Self> {
        Self::open_with_options(config, false, false, None, false)
    }

    /// Opens a live low-latency decoder (HEVC / AV1).
    pub(super) fn open_live(
        config: &VodConfig,
        prefer_d3d11: bool,
        gpu_output: bool,
        adapter_luid: Option<u64>,
    ) -> Result<Self> {
        let options = Options {
            config: config.clone(),
            gpu_output,
            adapter_luid,
            live: true,
        };
        Self::open_path(options, prefer_d3d11, true)
    }

    pub(super) fn open_with_options(
        config: &VodConfig,
        prefer_d3d11: bool,
        gpu_output: bool,
        adapter_luid: Option<u64>,
        allow_d3d11_fallback: bool,
    ) -> Result<Self> {
        let options = Options {
            config: config.clone(),
            gpu_output,
            adapter_luid,
            live: false,
        };
        Self::open_path(options, prefer_d3d11, allow_d3d11_fallback)
    }

    fn open_path(options: Options, prefer_d3d11: bool, allow_d3d11: bool) -> Result<Self> {
        if options.config.codec != VideoCodec::Hevc || !direct3d_allowed() {
            return Self::open_media_foundation(&options, prefer_d3d11, allow_d3d11);
        }
        // Live streams come from many encoders and lose packets; the extension has more use behind it there.
        if prefer_d3d11
            && options.live
            && let Ok(decoder) = Self::open_media_foundation(&options, true, allow_d3d11)
        {
            return Ok(decoder);
        }
        if prefer_d3d11 {
            let error = match Self::open_direct3d(&options) {
                Ok(decoder) => return Ok(decoder),
                Err(error) => error,
            };
            tracing::debug!("D3D11 HEVC decoder unavailable, trying Media Foundation: {error}");
            // Without any decoder the first reason is the useful one: Media Foundation only lacks its extension.
            return Self::open_media_foundation(&options, true, allow_d3d11).map_err(|_| error);
        }
        // Whoever asks for the CPU gets the extension's CPU decoder if there is one.
        match Self::open_media_foundation(&options, false, false) {
            Err(error) if allow_d3d11 => {
                tracing::debug!("no HEVC decoder on the CPU, using D3D11: {error}");
                Self::open_direct3d(&options)
            }
            result => result,
        }
    }

    fn open_direct3d(options: &Options) -> Result<Self> {
        let Options {
            config,
            gpu_output,
            adapter_luid,
            live,
        } = options;
        let decoder =
            HevcDecoder::open(config, *gpu_output, *adapter_luid, *live).or_else(|error| {
                // The card that draws cannot, but the default one may; its pictures go through memory.
                if adapter_luid.is_none() {
                    return Err(error);
                }
                HevcDecoder::open(config, false, None, *live).map_err(|_| error)
            })?;
        Ok(Self {
            path: Path::Direct3d(Box::new(decoder)),
            untried: Some(options.clone()),
            last_pts: 0,
        })
    }

    fn open_media_foundation(
        options: &Options,
        prefer_d3d11: bool,
        allow_d3d11: bool,
    ) -> Result<Self> {
        let mut config = options.config.clone();
        if config.codec == VideoCodec::Hevc {
            if !media_foundation_allowed() {
                return Err(Error::unavailable("no Media Foundation HEVC decoder"));
            }
            // The extension takes the parameter sets from the packets.
            config.extra_data.clear();
        }
        let (gpu_output, adapter_luid) = (options.gpu_output, options.adapter_luid);
        let decoder = if options.live {
            MfCodecDecoder::open_live(&config, prefer_d3d11, gpu_output, adapter_luid)
        } else {
            MfCodecDecoder::open_with_options(
                &config,
                prefer_d3d11,
                gpu_output,
                adapter_luid,
                allow_d3d11,
            )
        }?;
        Ok(Self {
            path: Path::MediaFoundation(decoder),
            untried: None,
            last_pts: 0,
        })
    }

    pub(super) fn backend(&self) -> Backend {
        match &self.path {
            Path::MediaFoundation(decoder) => decoder.backend(),
            Path::Direct3d(_) => Backend::Hardware,
        }
    }

    pub(super) fn backend_name(&self) -> &'static str {
        match &self.path {
            Path::MediaFoundation(decoder) => decoder.backend_name(),
            Path::Direct3d(_) => "D3D11",
        }
    }

    /// The name of the live HEVC decoder in the stream's statistics.
    pub(super) fn live_hevc_name(&self) -> &'static str {
        match &self.path {
            Path::MediaFoundation(decoder) if decoder.uses_d3d11() => "MF HEVC/D3D11",
            Path::MediaFoundation(_) => "MF HEVC",
            Path::Direct3d(_) => "HEVC/D3D11",
        }
    }

    pub(super) fn uses_d3d11(&self) -> bool {
        match &self.path {
            Path::MediaFoundation(decoder) => decoder.uses_d3d11(),
            Path::Direct3d(_) => true,
        }
    }

    pub(super) fn output_dimensions(&self) -> Option<(u32, u32)> {
        match &self.path {
            Path::MediaFoundation(decoder) => decoder.output_dimensions(),
            Path::Direct3d(decoder) => decoder.output_dimensions(),
        }
    }

    /// Feeds one live access unit and returns the newest decoded picture (if ready).
    pub(super) fn decode_live(
        &mut self,
        access_unit: &[u8],
        is_keyframe: bool,
    ) -> Result<Option<Picture>> {
        if let Path::MediaFoundation(decoder) = &mut self.path {
            return decoder.decode_live(access_unit, is_keyframe);
        }
        self.last_pts = self.last_pts.saturating_add(1);
        let pictures = self.decode_vod(access_unit, self.last_pts, is_keyframe)?;
        Ok(pictures.into_iter().last().map(|(_, picture)| picture))
    }

    pub(super) fn decode_vod(
        &mut self,
        packet: &[u8],
        pts_100ns: i64,
        is_keyframe: bool,
    ) -> Result<Vec<(i64, Picture)>> {
        let decoder = match &mut self.path {
            Path::MediaFoundation(decoder) => {
                return decoder.decode_vod(packet, pts_100ns, is_keyframe);
            }
            Path::Direct3d(decoder) => decoder,
        };
        let error = match decoder.decode(packet, pts_100ns, is_keyframe) {
            Ok(pictures) => {
                if !pictures.is_empty() {
                    self.untried = None;
                }
                return Ok(pictures);
            }
            Err(error) => error,
        };
        // Only a keyframe lets another decoder start.
        if is_keyframe && let Some(options) = self.untried.take() {
            match Self::open_media_foundation(&options, true, true) {
                Ok(mut other) => {
                    tracing::debug!("D3D11 HEVC failed at once, using Media Foundation: {error}");
                    if let Ok(pictures) = other.decode_vod(packet, pts_100ns, is_keyframe) {
                        *self = other;
                        return Ok(pictures);
                    }
                }
                Err(other) => tracing::debug!("no Media Foundation HEVC decoder: {other}"),
            }
        }
        Err(error)
    }

    pub(super) fn drain_eos(&mut self) -> Result<Vec<(i64, Picture)>> {
        match &mut self.path {
            Path::MediaFoundation(decoder) => decoder.drain_eos(),
            Path::Direct3d(decoder) => decoder.drain(),
        }
    }

    pub(super) fn flush(&mut self) -> Result<()> {
        match &mut self.path {
            Path::MediaFoundation(decoder) => decoder.flush(),
            Path::Direct3d(decoder) => decoder.flush(),
        }
    }
}

/// Tests turn Media Foundation's HEVC decoder off, as on a PC without the extension.
#[cfg(test)]
pub(super) mod test_switch {
    use std::cell::Cell;

    thread_local! {
        pub(super) static NO_MEDIA_FOUNDATION: Cell<bool> = const { Cell::new(false) };
        pub(super) static NO_DIRECT3D: Cell<bool> = const { Cell::new(false) };
    }

    /// Runs `work` with only one of the two HEVC paths.
    pub(in crate::decode) fn only<T>(direct3d: bool, work: impl FnOnce() -> T) -> T {
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                NO_MEDIA_FOUNDATION.set(false);
                NO_DIRECT3D.set(false);
            }
        }
        let _restore = Restore;
        NO_MEDIA_FOUNDATION.set(direct3d);
        NO_DIRECT3D.set(!direct3d);
        work()
    }
}
