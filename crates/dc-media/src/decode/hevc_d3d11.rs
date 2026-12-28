//! HEVC on the graphics card without a Media Foundation decoder: Windows ships none, its HEVC transform is a separate
//! Store download. The bitstream headers are read here (`hevc_syntax.rs`, `hevc_dpb.rs`) and each picture goes to the
//! card's own decoder through `ID3D11VideoDecoder`, as the DXVA specification for HEVC describes: picture parameters,
//! scaling lists, the slices' positions and their untouched bytes.
#![allow(unsafe_code)]

use super::VodConfig;
use super::d3d11::{D3d11Readback, MAX_OUTPUT_BYTES};
use super::hevc_dpb::{Output, PictureBuffer, PicturePlan, Step, check_supported, surface_count};
use super::hevc_syntax::{NAL_EOB, NAL_EOS, NalHeader, Pps, ScalingLists, Sps, starts_picture};
use super::mf_codec::{HdrSpec, HdrTransfer, OutputFormat, PixelKind, decode_surface};
use super::p010::P010Converter;
use crate::h264::{self, VideoSignal};
use crate::hevc::{NAL_PPS, NAL_SPS};
use crate::mfrt::Runtime;
use crate::{Error, Picture, Result};
use std::sync::OnceLock;
use std::time::Duration;
use windows::{
    Win32::{
        Foundation::E_OUTOFMEMORY,
        Graphics::{Direct3D11::*, Dxgi::Common::*, Dxgi::DXGI_ERROR_WAS_STILL_DRAWING},
    },
    core::{GUID, HRESULT, Interface},
};

/// The decoder surfaces of HEVC are aligned to 128 samples.
const SURFACE_ALIGNMENT: u32 = 128;
/// Zero bytes after the last slice make the bitstream a multiple of this.
const BITSTREAM_ALIGNMENT: usize = 128;
const START_CODE: [u8; 3] = [0, 0, 1];
/// What a card that is still busy answers: `E_PENDING`, or on some drivers `D3DERR_WASSTILLDRAWING`.
const PENDING: HRESULT = HRESULT(0x8000_000A_u32 as i32);
const WAS_STILL_DRAWING: HRESULT = HRESULT(0x8876_021C_u32 as i32);
/// A busy card gets this many tries, two milliseconds apart.
const BEGIN_TRIES: u32 = 50;

type Crop = (u32, u32, u32, u32);

/// `DXVA_PicParams_HEVC`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct PicParams {
    width_in_min_cbs: u16,
    height_in_min_cbs: u16,
    format_and_sequence_flags: u16,
    current: u8,
    max_dec_pic_buffering_minus1: u8,
    log2_min_cb_minus3: u8,
    log2_diff_max_min_cb: u8,
    log2_min_tb_minus2: u8,
    log2_diff_max_min_tb: u8,
    max_transform_depth_inter: u8,
    max_transform_depth_intra: u8,
    num_short_term_sets: u8,
    num_long_term_pictures: u8,
    ref_idx_l0_minus1: u8,
    ref_idx_l1_minus1: u8,
    init_qp_minus26: i8,
    short_term_source_len: u8,
    short_term_bits: u16,
    reserved2: u16,
    coding_tools: u32,
    picture_properties: u32,
    cb_qp_offset: i8,
    cr_qp_offset: i8,
    tile_columns_minus1: u8,
    tile_rows_minus1: u8,
    column_width_minus1: [u16; 19],
    row_height_minus1: [u16; 21],
    cu_qp_delta_depth: u8,
    beta_offset_div2: i8,
    tc_offset_div2: i8,
    log2_parallel_merge_minus2: u8,
    current_poc: i32,
    references: [u8; 15],
    reserved5: u8,
    reference_pocs: [i32; 15],
    set_before: [u8; 8],
    set_after: [u8; 8],
    set_long_term: [u8; 8],
    reserved6: u16,
    reserved7: u16,
    feedback_number: u32,
}

/// `DXVA_Qmatrix_HEVC`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Qmatrix {
    size4: [[u8; 16]; 6],
    size8: [[u8; 64]; 6],
    size16: [[u8; 64]; 6],
    size32: [[u8; 64]; 2],
    dc16: [u8; 6],
    dc32: [u8; 2],
}

/// `DXVA_Slice_HEVC_Short`.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct SliceShort {
    location: u32,
    size: u32,
    bad_chopping: u16,
}

/// Structures made of nothing but integers without padding, as the driver reads them.
trait DriverData: Copy {}
impl DriverData for PicParams {}
impl DriverData for Qmatrix {}
impl DriverData for SliceShort {}

fn bytes_of<T: DriverData>(data: &[T]) -> &[u8] {
    // SAFETY: `DriverData` types are packed integers: no padding, every byte initialized.
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), size_of_val(data)) }
}

/// A word of bit fields, from the lowest bit up: value and width of each.
fn pack(fields: &[(u32, u32)]) -> u32 {
    let mut at = 0;
    fields.iter().fold(0, |word, &(value, width)| {
        let field = (value & ((1 << width) - 1)) << at;
        at += width;
        word | field
    })
}

/// The first `N` values of `list`, with `rest` for those it lacks.
fn filled<T: Copy, const N: usize>(list: &[T], rest: T) -> [T; N] {
    std::array::from_fn(|index| list.get(index).copied().unwrap_or(rest))
}

impl PicParams {
    fn new(plan: &PicturePlan, feedback_number: u32) -> Self {
        let (sps, pps): (&Sps, &Pps) = (&plan.sps, &plan.pps);
        let bit = |flag: bool| (u32::from(flag), 1);
        let min_cb = sps.log2_min_cb_minus3 + 3;
        let pcm = sps.pcm.as_ref();
        let tiles = pps.tiles.as_ref();
        let sizes = tiles.and_then(|tiles| tiles.sizes.as_ref());
        let coding_tools = pack(&[
            bit(sps.scaling.is_some()),
            bit(sps.amp),
            bit(sps.sao),
            bit(pcm.is_some()),
            (pcm.map_or(0, |pcm| pcm.luma_depth_minus1.into()), 4),
            (pcm.map_or(0, |pcm| pcm.chroma_depth_minus1.into()), 4),
            (pcm.map_or(0, |pcm| pcm.log2_min_size_minus3.into()), 2),
            (pcm.map_or(0, |pcm| pcm.log2_diff_max_min_size.into()), 2),
            bit(pcm.is_some_and(|pcm| pcm.loop_filter_disabled)),
            bit(sps.long_term.is_some()),
            bit(sps.temporal_mvp),
            bit(sps.strong_intra_smoothing),
            bit(pps.dependent_slices),
            bit(pps.output_flag_present),
            (pps.extra_slice_header_bits.into(), 3),
            bit(pps.sign_data_hiding),
            bit(pps.cabac_init_present),
        ]);
        let picture_properties = pack(&[
            bit(pps.constrained_intra_pred),
            bit(pps.transform_skip),
            bit(pps.cu_qp_delta_depth.is_some()),
            bit(pps.slice_chroma_qp_offsets),
            bit(pps.weighted_pred),
            bit(pps.weighted_bipred),
            bit(pps.transquant_bypass),
            bit(tiles.is_some()),
            bit(pps.entropy_sync),
            // Even spacing and filtering across tiles are inferred to be on without tiles.
            bit(sizes.is_none()),
            bit(tiles.is_none_or(|tiles| tiles.loop_filter_across)),
            bit(pps.loop_filter_across_slices),
            bit(pps.deblocking_override),
            bit(pps.deblocking_disabled),
            bit(pps.lists_modification),
            bit(pps.slice_header_extension),
            bit(plan.header.is_irap()),
            bit(plan.header.is_idr()),
            // Every slice of a random access picture is an I slice.
            bit(plan.header.is_irap()),
        ]);
        let references: Vec<u8> = plan
            .references
            .iter()
            .map(|reference| reference.surface as u8 | (u8::from(reference.long_term) << 7))
            .collect();
        let pocs: Vec<i32> = plan.references.iter().map(|r| r.poc).collect();
        Self {
            width_in_min_cbs: (sps.width >> min_cb) as u16,
            height_in_min_cbs: (sps.height >> min_cb) as u16,
            format_and_sequence_flags: pack(&[
                (sps.chroma_format_idc.into(), 2),
                (0, 1),
                (u32::from(sps.luma_depth) - 8, 3),
                (u32::from(sps.chroma_depth) - 8, 3),
                (u32::from(sps.log2_max_poc_lsb) - 4, 4),
            ]) as u16,
            current: plan.surface as u8,
            max_dec_pic_buffering_minus1: sps.max_dec_pic_buffering - 1,
            log2_min_cb_minus3: sps.log2_min_cb_minus3,
            log2_diff_max_min_cb: sps.log2_diff_max_min_cb,
            log2_min_tb_minus2: sps.log2_min_tb_minus2,
            log2_diff_max_min_tb: sps.log2_diff_max_min_tb,
            max_transform_depth_inter: sps.max_transform_depth_inter,
            max_transform_depth_intra: sps.max_transform_depth_intra,
            num_short_term_sets: sps.short_term_sets.len() as u8,
            num_long_term_pictures: sps.long_term.as_ref().map_or(0, Vec::len) as u8,
            ref_idx_l0_minus1: pps.ref_idx_l0_minus1,
            ref_idx_l1_minus1: pps.ref_idx_l1_minus1,
            init_qp_minus26: pps.init_qp_minus26,
            short_term_source_len: plan.slice.short_term_source_len,
            short_term_bits: plan.slice.short_term_bits,
            reserved2: 0,
            coding_tools,
            picture_properties,
            cb_qp_offset: pps.cb_qp_offset,
            cr_qp_offset: pps.cr_qp_offset,
            tile_columns_minus1: tiles.map_or(0, |tiles| tiles.columns_minus1),
            tile_rows_minus1: tiles.map_or(0, |tiles| tiles.rows_minus1),
            column_width_minus1: sizes.map_or([0; 19], |sizes| filled(&sizes.0, 0)),
            row_height_minus1: sizes.map_or([0; 21], |sizes| filled(&sizes.1, 0)),
            cu_qp_delta_depth: pps.cu_qp_delta_depth.unwrap_or(0),
            beta_offset_div2: pps.beta_offset_div2,
            tc_offset_div2: pps.tc_offset_div2,
            log2_parallel_merge_minus2: pps.log2_parallel_merge_minus2,
            current_poc: plan.poc,
            references: filled(&references, 0xff),
            reserved5: 0,
            reference_pocs: filled(&pocs, 0),
            set_before: filled(&plan.before, 0xff),
            set_after: filled(&plan.after, 0xff),
            set_long_term: filled(&plan.long_term, 0xff),
            reserved6: 0,
            reserved7: 0,
            feedback_number,
        }
    }
}

impl Qmatrix {
    fn new(lists: &ScalingLists) -> Self {
        Self {
            size4: lists.size4,
            size8: lists.size8,
            size16: lists.size16,
            size32: lists.size32,
            dc16: lists.dc16,
            dc32: lists.dc32,
        }
    }
}

/// Writes the slices, each behind a start code, and zeros up to the alignment, which count into the last slice.
/// Gives where the slices are and the bytes used, or `None` when they do not fit.
fn write_slices(to: &mut [u8], slices: &[&[u8]]) -> Option<(Vec<SliceShort>, usize)> {
    let mut at = 0;
    let mut control = Vec::with_capacity(slices.len());
    for slice in slices {
        let size = START_CODE.len() + slice.len();
        let (start, data) = to.get_mut(at..at + size)?.split_at_mut(START_CODE.len());
        start.copy_from_slice(&START_CODE);
        data.copy_from_slice(slice);
        control.push(SliceShort {
            location: u32::try_from(at).ok()?,
            size: u32::try_from(size).ok()?,
            bad_chopping: 0,
        });
        at += size;
    }
    let end = at.next_multiple_of(BITSTREAM_ALIGNMENT).min(to.len());
    to[at..end].fill(0);
    let last = control.last_mut()?;
    last.size += (end - at) as u32;
    Some((control, end))
}

fn copy(to: &mut [u8], from: &[u8]) -> Option<usize> {
    to.get_mut(..from.len())?.copy_from_slice(from);
    Some(from.len())
}

/// PQ and HLG pictures, which are tone-mapped. Without a matrix or primaries they count as BT.2020 (BT.2100).
fn hdr_spec(signal: Option<VideoSignal>) -> Option<HdrSpec> {
    let signal = signal?;
    Some(HdrSpec {
        transfer: match signal.transfer? {
            16 => HdrTransfer::Pq,
            18 => HdrTransfer::Hlg,
            _ => return None,
        },
        bt2020_matrix: matches!(signal.matrix, None | Some(2 | 9 | 10)),
        bt2020_primaries: matches!(signal.primaries, None | Some(2 | 9)),
        full_range: signal.full_range,
    })
}

fn profile(depth: u8) -> (GUID, DXGI_FORMAT) {
    if depth == 10 {
        (D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10, DXGI_FORMAT_P010)
    } else {
        (D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, DXGI_FORMAT_NV12)
    }
}

/// The card's video interface, when it decodes HEVC of this bit depth.
fn video_device(readback: &D3d11Readback, depth: u8) -> Result<ID3D11VideoDevice> {
    let video: ID3D11VideoDevice = readback
        .device()
        .cast()
        .map_err(|e| Error::unavailable(format!("D3D11 video device: {e}")))?;
    let (wanted, format) = profile(depth);
    // SAFETY: capability queries on a live video device.
    let supported = unsafe {
        (0..video.GetVideoDecoderProfileCount())
            .any(|index| video.GetVideoDecoderProfile(index) == Ok(wanted))
            && video
                .CheckVideoDecoderFormat(&wanted, format)
                .is_ok_and(|supported| supported.as_bool())
    };
    if !supported {
        return Err(Error::unavailable(format!(
            "the graphics card has no {depth}-bit HEVC decoder"
        )));
    }
    Ok(video)
}

/// Whether the default graphics card decodes HEVC.
pub(super) fn probe() -> bool {
    static FOUND: OnceLock<bool> = OnceLock::new();
    *FOUND.get_or_init(|| {
        let result = Runtime::open().and_then(|_runtime| {
            let readback = D3d11Readback::open_for_adapter(None)?;
            video_device(&readback, 8).map(drop)
        });
        tracing::debug!(found = result.is_ok(), "probed the D3D11 HEVC decoder");
        result.is_ok()
    })
}

/// Coded width and height, bit depth and number of surfaces.
type SessionFormat = (u32, u32, u8, usize);

fn session_format(sps: &Sps) -> SessionFormat {
    (sps.width, sps.height, sps.luma_depth, surface_count(sps))
}

/// The card's decoder and its surfaces for one picture format.
struct Session {
    format: SessionFormat,
    crop: Crop,
    hdr: Option<HdrSpec>,
    decoder: ID3D11VideoDecoder,
    /// One output view per surface, each a slice of `surfaces`.
    views: Vec<ID3D11VideoDecoderOutputView>,
    surfaces: ID3D11Texture2D,
}

impl Session {
    fn new(readback: &D3d11Readback, sps: &Sps) -> Result<Self> {
        let failed = |what: &'static str| {
            move |error: windows::core::Error| {
                Error::unavailable(format!("D3D11 HEVC {what}: {error}"))
            }
        };
        let missing = || Error::unavailable("D3D11 HEVC decoder object was null");
        let format = session_format(sps);
        let (guid, pixels) = profile(sps.luma_depth);
        let video = video_device(readback, sps.luma_depth)?;
        let desc = D3D11_VIDEO_DECODER_DESC {
            Guid: guid,
            SampleWidth: sps.width,
            SampleHeight: sps.height,
            OutputFormat: pixels,
        };
        // SAFETY: descriptions and out-pointers are stack locals; every view names a slice of `surfaces`.
        unsafe {
            let count = video
                .GetVideoDecoderConfigCount(&desc)
                .map_err(failed("configurations"))?;
            let config = (0..count)
                .filter_map(|index| {
                    let mut config = D3D11_VIDEO_DECODER_CONFIG::default();
                    video
                        .GetVideoDecoderConfig(&desc, index, &mut config)
                        .ok()
                        .map(|()| config)
                })
                // 1: the driver takes the slices as they are, with the short slice structure.
                .find(|config| config.ConfigBitstreamRaw == 1)
                .ok_or_else(|| Error::unavailable("no D3D11 HEVC configuration for this size"))?;
            let decoder = video
                .CreateVideoDecoder(&desc, &config)
                .map_err(failed("decoder"))?;
            let texture = D3D11_TEXTURE2D_DESC {
                Width: sps.width.next_multiple_of(SURFACE_ALIGNMENT),
                Height: sps.height.next_multiple_of(SURFACE_ALIGNMENT),
                MipLevels: 1,
                ArraySize: format.3 as u32,
                Format: pixels,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_DECODER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut surfaces = None;
            readback
                .device()
                .CreateTexture2D(&texture, None, Some(&mut surfaces))
                .map_err(failed("surfaces"))?;
            let surfaces = surfaces.ok_or_else(missing)?;
            let views = (0..texture.ArraySize)
                .map(|slice| {
                    let desc = D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC {
                        DecodeProfile: guid,
                        ViewDimension: D3D11_VDOV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_VIDEO_DECODER_OUTPUT_VIEW_DESC_0 {
                            Texture2D: D3D11_TEX2D_VDOV { ArraySlice: slice },
                        },
                    };
                    let mut view = None;
                    video
                        .CreateVideoDecoderOutputView(&surfaces, &desc, Some(&mut view))
                        .map_err(failed("output view"))?;
                    view.ok_or_else(missing)
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(Self {
                format,
                crop: sps.crop,
                hdr: hdr_spec(sps.signal),
                decoder,
                views,
                surfaces,
            })
        }
    }

    /// Decodes one picture into its surface.
    fn decode(
        &self,
        readback: &D3d11Readback,
        plan: &PicturePlan,
        slices: &[&[u8]],
        feedback_number: u32,
    ) -> windows::core::Result<()> {
        let view = self
            .views
            .get(plan.surface)
            .ok_or_else(windows::core::Error::empty)?;
        let params = PicParams::new(plan, feedback_number);
        // The lists of the picture replace those of the sequence.
        let lists = plan.sps.scaling.as_ref();
        let matrix = lists.map(|lists| Qmatrix::new(plan.pps.scaling.as_ref().unwrap_or(lists)));
        let mut attempt = 1;
        loop {
            let result = readback.with_context(|context| {
                let video: ID3D11VideoContext = context.cast()?;
                // SAFETY: decoder, view and context belong to one device whose context stays locked until the frame
                // has ended, and all surface numbers of a plan are below the number of surfaces.
                unsafe {
                    for &(target, source) in &plan.fills {
                        context.CopySubresourceRegion(
                            &self.surfaces,
                            target as u32,
                            0,
                            0,
                            0,
                            &self.surfaces,
                            source as u32,
                            None,
                        );
                    }
                    video.DecoderBeginFrame(&self.decoder, view, 0, None)?;
                    let submitted = self.submit(&video, &params, matrix.as_ref(), slices);
                    let ended = video.DecoderEndFrame(&self.decoder);
                    submitted.and(ended)
                }
            });
            match result {
                Err(error)
                    if attempt < BEGIN_TRIES
                        && matches!(
                            error.code(),
                            PENDING | WAS_STILL_DRAWING | DXGI_ERROR_WAS_STILL_DRAWING
                        ) =>
                {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(2));
                }
                result => return result,
            }
        }
    }

    /// Fills the driver's buffers and hands them in.
    ///
    /// # Safety
    /// Must run between `DecoderBeginFrame` and `DecoderEndFrame` with the context locked.
    unsafe fn submit(
        &self,
        video: &ID3D11VideoContext,
        params: &PicParams,
        matrix: Option<&Qmatrix>,
        slices: &[&[u8]],
    ) -> windows::core::Result<()> {
        let mut control = Vec::new();
        // SAFETY: as required of the caller.
        unsafe {
            let mut buffers = vec![self.fill_buffer(
                video,
                D3D11_VIDEO_DECODER_BUFFER_PICTURE_PARAMETERS,
                |to| copy(to, bytes_of(std::slice::from_ref(params))),
            )?];
            if let Some(matrix) = matrix {
                buffers.push(self.fill_buffer(
                    video,
                    D3D11_VIDEO_DECODER_BUFFER_INVERSE_QUANTIZATION_MATRIX,
                    |to| copy(to, bytes_of(std::slice::from_ref(matrix))),
                )?);
            }
            buffers.push(
                self.fill_buffer(video, D3D11_VIDEO_DECODER_BUFFER_BITSTREAM, |to| {
                    let (placed, used) = write_slices(to, slices)?;
                    control = placed;
                    Some(used)
                })?,
            );
            buffers.push(self.fill_buffer(
                video,
                D3D11_VIDEO_DECODER_BUFFER_SLICE_CONTROL,
                |to| copy(to, bytes_of(&control)),
            )?);
            video.SubmitDecoderBuffers(&self.decoder, &buffers)
        }
    }

    /// Lets `fill` write one of the driver's buffers; it gives the number of bytes used, or `None` when the data does
    /// not fit.
    ///
    /// # Safety
    /// As for [`Self::submit`].
    unsafe fn fill_buffer(
        &self,
        video: &ID3D11VideoContext,
        kind: D3D11_VIDEO_DECODER_BUFFER_TYPE,
        fill: impl FnOnce(&mut [u8]) -> Option<usize>,
    ) -> windows::core::Result<D3D11_VIDEO_DECODER_BUFFER_DESC> {
        let (mut size, mut data) = (0u32, std::ptr::null_mut());
        // SAFETY: the driver gives `size` writable bytes that stay valid until the buffer is released below.
        let used = unsafe {
            video.GetDecoderBuffer(&self.decoder, kind, &mut size, &mut data)?;
            let used = if data.is_null() {
                None
            } else {
                fill(std::slice::from_raw_parts_mut(data.cast(), size as usize))
            };
            video.ReleaseDecoderBuffer(&self.decoder, kind)?;
            used
        };
        let used = used.ok_or_else(|| {
            windows::core::Error::new(
                E_OUTOFMEMORY,
                "the picture does not fit the driver's buffer",
            )
        })?;
        Ok(D3D11_VIDEO_DECODER_BUFFER_DESC {
            BufferType: kind,
            DataSize: used as u32,
            ..Default::default()
        })
    }
}

/// A picture being collected: its plan and the slices found so far.
type Current<'a> = Option<(Box<PicturePlan>, Vec<&'a [u8]>)>;

// Field order: everything made from the device drops before `readback`, and that before `_runtime`.
pub(super) struct HevcDecoder {
    session: Option<Session>,
    converter: Option<P010Converter>,
    /// The card cannot convert 10-bit pictures itself; they go through the CPU.
    converter_failed: bool,
    readback: D3d11Readback,
    _runtime: Runtime,
    pictures: PictureBuffer,
    gpu_output: bool,
    adapter_luid: Option<u64>,
    feedback_number: u32,
}

impl HevcDecoder {
    /// Opens the decoder of the graphics card `adapter_luid` (the default one when `None`). `config.extra_data` can
    /// hold the parameter sets as Annex B; a stream they describe that the card cannot decode fails here. `live` shows
    /// every picture at once.
    pub(super) fn open(
        config: &VodConfig,
        gpu_output: bool,
        adapter_luid: Option<u64>,
        live: bool,
    ) -> Result<Self> {
        let runtime = Runtime::open()?;
        let mut pictures = PictureBuffer::new(live);
        let mut depth = 8;
        for nal in h264::nals(&config.extra_data) {
            if let Some(sps) = Sps::parse(nal) {
                check_supported(&sps)?;
                depth = depth.max(sps.luma_depth);
            }
            read_parameter_set(&mut pictures, nal);
        }
        let readback = D3d11Readback::open_for_adapter(adapter_luid)?;
        video_device(&readback, depth)?;
        tracing::debug!(
            adapter_luid = readback.adapter_luid(),
            gpu_output,
            live,
            "D3D11 HEVC decoder opened"
        );
        Ok(Self {
            session: None,
            converter: None,
            converter_failed: false,
            readback,
            _runtime: runtime,
            pictures,
            gpu_output,
            adapter_luid,
            feedback_number: 0,
        })
    }

    pub(super) fn output_dimensions(&self) -> Option<(u32, u32)> {
        self.session
            .as_ref()
            .map(|session| (session.crop.2, session.crop.3))
    }

    /// Decodes one access unit (Annex B) and gives the pictures that are due, in display order.
    pub(super) fn decode(
        &mut self,
        packet: &[u8],
        pts_100ns: i64,
        is_keyframe: bool,
    ) -> Result<Vec<(i64, Picture)>> {
        if self.readback.is_lost() {
            if !is_keyframe {
                return Err(Error::failed("D3D11 video device lost"));
            }
            self.reopen()?;
        }
        let mut shown = Vec::new();
        let mut failure = None;
        let mut current: Current = None;
        for nal in h264::nals(packet) {
            let Some(header) = NalHeader::read(nal).filter(|header| header.layer == 0) else {
                continue;
            };
            let ends_sequence = matches!(header.kind, NAL_EOS | NAL_EOB);
            if ends_sequence || (header.is_slice() && starts_picture(nal) == Some(true)) {
                self.complete(current.take(), &mut shown, &mut failure);
                if ends_sequence {
                    self.pictures.end_sequence();
                    continue;
                }
                match self.begin(header, nal, pts_100ns, &mut shown, &mut failure) {
                    Ok(plan) => current = plan.map(|plan| (plan, vec![nal])),
                    Err(error) => failure = Some(error),
                }
            } else if header.is_slice() {
                if let Some((_, slices)) = &mut current {
                    slices.push(nal);
                }
            } else {
                read_parameter_set(&mut self.pictures, nal);
            }
        }
        self.complete(current, &mut shown, &mut failure);
        match failure {
            Some(error) if shown.is_empty() => Err(error),
            Some(error) => {
                tracing::debug!("D3D11 HEVC picture lost: {error}");
                Ok(shown)
            }
            None => Ok(shown),
        }
    }

    /// The pictures still waiting for their turn, at the end of the stream.
    pub(super) fn drain(&mut self) -> Result<Vec<(i64, Picture)>> {
        let output = self.pictures.drain();
        self.pictures.reset();
        let mut shown = Vec::new();
        self.show(output, &mut shown)?;
        Ok(shown)
    }

    /// Forgets everything decoded, for a seek.
    pub(super) fn flush(&mut self) -> Result<()> {
        self.pictures.reset();
        if self.readback.is_lost() {
            return self.reopen();
        }
        Ok(())
    }

    fn reopen(&mut self) -> Result<()> {
        self.session = None;
        self.converter = None;
        self.pictures.reset();
        self.readback = D3d11Readback::open_for_adapter(self.adapter_luid)?;
        Ok(())
    }

    /// Plans the picture `nal` starts and makes room for it. `None` for a picture that is skipped.
    fn begin(
        &mut self,
        header: NalHeader,
        nal: &[u8],
        pts_100ns: i64,
        shown: &mut Vec<(i64, Picture)>,
        failure: &mut Option<Error>,
    ) -> Result<Option<Box<PicturePlan>>> {
        let Step::Decode {
            output,
            new_sequence,
            plan,
        } = self.pictures.begin(header, nal, pts_100ns)?
        else {
            return Ok(None);
        };
        if let Err(error) = self.show(output, shown) {
            *failure = Some(error);
        }
        if new_sequence && let Err(error) = self.prepare(&plan.sps) {
            // Nothing can be decoded until the next keyframe tries again.
            self.pictures.reset();
            return Err(error);
        }
        Ok(Some(plan))
    }

    /// Gets decoder and surfaces ready for a new sequence.
    fn prepare(&mut self, sps: &Sps) -> Result<()> {
        match &mut self.session {
            Some(session) if session.format == session_format(sps) => {
                session.crop = sps.crop;
                session.hdr = hdr_spec(sps.signal);
            }
            _ => {
                // The old surfaces go first, so both sets never exist at once.
                self.session = None;
                self.session = Some(Session::new(&self.readback, sps)?);
            }
        }
        Ok(())
    }

    fn complete(
        &mut self,
        current: Current,
        shown: &mut Vec<(i64, Picture)>,
        failure: &mut Option<Error>,
    ) {
        let Some((plan, slices)) = current else {
            return;
        };
        let Some(session) = &self.session else {
            return;
        };
        self.feedback_number = self.feedback_number.wrapping_add(1).max(1);
        if let Err(error) = session.decode(&self.readback, &plan, &slices, self.feedback_number) {
            self.readback.check_error(error.code());
            self.pictures.abandon(&plan);
            *failure = Some(Error::failed(format!("D3D11 HEVC decode: {error}")));
        }
        let output = self.pictures.finish(&plan);
        if let Err(error) = self.show(output, shown) {
            *failure = Some(error);
        }
    }

    fn show(&mut self, output: Vec<Output>, shown: &mut Vec<(i64, Picture)>) -> Result<()> {
        for (surface, pts_100ns) in output {
            shown.push((pts_100ns, self.picture(surface as u32)?));
        }
        Ok(())
    }

    /// The decoded picture on `surface`, as shared NV12 texture when asked for and in memory otherwise.
    fn picture(&mut self, surface: u32) -> Result<Picture> {
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| Error::failed("HEVC picture without a decoder"))?;
        let (surfaces, crop, hdr) = (&session.surfaces, session.crop, session.hdr);
        let ten_bit = session.format.2 == 10;
        if ten_bit && !self.converter_failed {
            let converted = match &mut self.converter {
                Some(converter) => Ok(converter),
                empty => P010Converter::new(self.readback.device()).map(|new| empty.insert(new)),
            }
            .and_then(|converter| converter.convert(&self.readback, surfaces, surface, crop, hdr));
            match converted {
                Ok(texture) => {
                    return export(
                        &mut self.readback,
                        (texture, 0),
                        (0, 0, crop.2, crop.3),
                        (PixelKind::Nv12, None),
                        self.gpu_output,
                    );
                }
                Err(error) => {
                    tracing::debug!("10-bit HEVC pictures go through the CPU: {error}");
                    self.converter_failed = true;
                }
            }
        }
        let kind = if ten_bit {
            PixelKind::P010
        } else {
            PixelKind::Nv12
        };
        export(
            &mut self.readback,
            (surfaces, surface),
            crop,
            (kind, hdr),
            self.gpu_output,
        )
    }
}

fn read_parameter_set(pictures: &mut PictureBuffer, nal: &[u8]) {
    match NalHeader::read(nal) {
        Some(header) if header.layer == 0 && header.kind == NAL_SPS => {
            if let Some(sps) = Sps::parse(nal) {
                pictures.set_sps(sps);
            }
        }
        Some(header) if header.layer == 0 && header.kind == NAL_PPS => {
            if let Some(pps) = Pps::parse(nal) {
                pictures.set_pps(pps);
            }
        }
        _ => {}
    }
}

fn export(
    readback: &mut D3d11Readback,
    (texture, subresource): (&ID3D11Texture2D, u32),
    crop: Crop,
    (kind, hdr): (PixelKind, Option<HdrSpec>),
    gpu_output: bool,
) -> Result<Picture> {
    let read = |bytes: &[u8], width, height, stride| {
        let format = OutputFormat {
            width,
            height,
            stride,
            crop,
            kind,
            hdr,
        };
        decode_surface(bytes, format)
    };
    if gpu_output {
        readback.export_or_read_texture_nv12(texture, subresource, crop, MAX_OUTPUT_BYTES, read)
    } else {
        readback.read_device_texture(texture, subresource, MAX_OUTPUT_BYTES, read)
    }
}

#[cfg(test)]
mod tests {
    use super::super::hevc_syntax::tests::{SpsSpec, Writer, pps_nal};
    use super::*;
    use crate::hevc::NAL_IDR_W_RADL;

    #[test]
    fn the_driver_structures_have_the_layout_of_dxva_h() {
        assert_eq!(size_of::<PicParams>(), 232);
        assert_eq!(size_of::<Qmatrix>(), 1000);
        assert_eq!(size_of::<SliceShort>(), 10);

        let mut pictures = PictureBuffer::new(false);
        let spec = SpsSpec {
            profile: 2,
            depth: 10,
            default_scaling: true,
            ..SpsSpec::default()
        };
        pictures.set_sps(Sps::parse(&spec.nal()).unwrap());
        let tiles = (3, 2, [10, 12], [9]);
        let pps = pps_nal(Some((tiles.0, tiles.1, &tiles.2, &tiles.3)));
        pictures.set_pps(Pps::parse(&pps).unwrap());
        let mut plan = |kind: u8, poc: u32| {
            let mut w = Writer::default();
            w.flag(true);
            if kind == NAL_IDR_W_RADL {
                w.flag(false).ue(0).ue(2);
            } else {
                // Its own reference picture set: the picture before it.
                w.ue(0).ue(1).bits(poc, 8).flag(false);
                w.ue(1).ue(0).ue(0).flag(true);
            }
            w.bits(0xffff, 16);
            let nal = w.nal(kind);
            let header = NalHeader::read(&nal).unwrap();
            let Ok(Step::Decode { plan, .. }) = pictures.begin(header, &nal, 0) else {
                panic!("no plan");
            };
            pictures.finish(&plan);
            plan
        };
        let first = PicParams::new(&plan(NAL_IDR_W_RADL, 0), 1);
        let second = PicParams::new(&plan(1, 1), 7);
        let first = bytes_of(std::slice::from_ref(&first));
        let bytes = bytes_of(std::slice::from_ref(&second));
        let word = |bytes: &[u8], at: usize| {
            u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        // 1920x1088 in blocks of 8; 4:2:0, ten bits twice, order counts of 8 bits.
        assert_eq!(bytes[..2], 240u16.to_le_bytes());
        assert_eq!(bytes[2..4], 136u16.to_le_bytes());
        assert_eq!(bytes[4..6], (1u16 | 2 << 3 | 2 << 6 | 4 << 9).to_le_bytes());
        assert_eq!((bytes[6], bytes[7]), (1, 4));
        // The bits of the set: two counts, a distance and its flag.
        assert_eq!(bytes[20..22], 6u16.to_le_bytes());
        // Scaling lists, AMP, SAO, temporal motion vectors, strong smoothing, sign hiding.
        let tools = 1 | 1 << 1 | 1 << 2 | 1 << 18 | 1 << 19 | 1 << 25;
        assert_eq!(word(bytes, 24), tools);
        // Transform skip, QP deltas, weighted prediction, tiles with filtering across them and slices, deblocking
        // override; and for the first picture IRAP, IDR and intra.
        let properties = 1 << 1 | 1 << 2 | 1 << 4 | 1 << 7 | 1 << 10 | 1 << 11 | 1 << 12;
        assert_eq!(word(bytes, 28), properties);
        assert_eq!(word(first, 28), properties | 7 << 16);
        assert_eq!(bytes[34..38], [2, 1, 9, 0]);
        assert_eq!(bytes[74..76], [8, 0]);
        assert_eq!(bytes[116..120], [1, 0xff, 2, 0]);
        assert_eq!(word(bytes, 120), 1);
        // One reference, picture 0 on surface 0.
        assert_eq!(bytes[124..126], [0, 0xff]);
        assert_eq!(word(bytes, 140), 0);
        assert_eq!(bytes[200..202], [0, 0xff]);
        assert_eq!((bytes[208], bytes[216]), (0xff, 0xff));
        assert_eq!(first[124..139], [0xff; 15]);
        assert_eq!(word(bytes, 228), 7);
    }

    #[test]
    fn slices_are_placed_behind_start_codes_and_padded() {
        let slices: [&[u8]; 2] = [&[1; 100], &[2; 60]];
        let mut buffer = [9; 512];
        let (control, used) = write_slices(&mut buffer, &slices).unwrap();
        assert_eq!(used, 256);
        let places: Vec<_> = control.iter().map(|c| (c.location, c.size)).collect();
        assert_eq!(places, [(0, 103), (103, 153)]);
        assert_eq!(buffer[..4], [0, 0, 1, 1]);
        assert_eq!(buffer[103..107], [0, 0, 1, 2]);
        assert!(buffer[166..256].iter().all(|byte| *byte == 0) && buffer[256] == 9);
        // The padding stops at the end of the buffer, and what does not fit is refused.
        assert_eq!(write_slices(&mut buffer[..170], &slices).unwrap().1, 170);
        assert!(write_slices(&mut buffer[..165], &slices).is_none());
        assert!(write_slices(&mut buffer, &[]).is_none());
    }

    #[test]
    fn only_pq_and_hlg_are_tone_mapped() {
        let signal = |transfer, matrix| {
            Some(VideoSignal {
                full_range: false,
                primaries: matrix,
                transfer,
                matrix,
                chroma_location: None,
            })
        };
        assert!(hdr_spec(None).is_none());
        assert!(hdr_spec(signal(Some(1), Some(1))).is_none());
        assert!(hdr_spec(signal(None, Some(9))).is_none());
        let pq = hdr_spec(signal(Some(16), Some(9))).unwrap();
        assert!(pq.transfer == HdrTransfer::Pq && pq.bt2020_matrix && pq.bt2020_primaries);
        let hlg = hdr_spec(signal(Some(18), None)).unwrap();
        assert!(hlg.transfer == HdrTransfer::Hlg && hlg.bt2020_matrix);
        assert!(!hdr_spec(signal(Some(18), Some(1))).unwrap().bt2020_matrix);
    }
}
