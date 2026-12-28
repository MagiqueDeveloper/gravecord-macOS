//! HEVC clips from this PC's own encoder through both Windows decoders: the graphics card driven directly
//! (`hevc_d3d11.rs`) and the Media Foundation extension. Decoding HEVC is exact, so the pictures must be the same.
//!
//! What the PC lacks (an encoder, the extension, a card with a decoder) is reported and skipped.
#![allow(unsafe_code)]

use super::codec::test_switch::only;
use super::hevc_syntax::tests::{Noise, Writer, write_set};
use super::hevc_syntax::{NAL_RASL_N, NAL_RASL_R, ShortTermSet, Sps};
use super::*;
use crate::hevc::{NAL_CRA_NUT, NAL_IDR_N_LP, NAL_PPS, NAL_SPS, NAL_VPS, is_keyframe, nal_type};
use crate::mfrt::Runtime;
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Graphics::Dxgi::{
            CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
            DXGI_QUERY_VIDEO_MEMORY_INFO, IDXGIAdapter3, IDXGIFactory1, IDXGIFactory4,
        },
        Media::MediaFoundation::*,
        System::{Com::CoTaskMemFree, Variant::VARIANT},
    },
    core::Interface,
};

const FRAME: i64 = 333_333;

#[derive(Clone, Copy)]
struct ClipSpec {
    width: u32,
    height: u32,
    pictures: u32,
    ten_bit: bool,
    gop: u32,
    /// `transfer_characteristics` of an HDR clip: 16 (PQ) or 18 (HLG).
    transfer: Option<u8>,
}

impl Default for ClipSpec {
    fn default() -> Self {
        Self {
            width: 640,
            height: 360,
            pictures: 24,
            ten_bit: false,
            gop: 12,
            transfer: None,
        }
    }
}

struct Unit {
    pts: i64,
    data: Vec<u8>,
    keyframe: bool,
}

/// A textured picture that moves, as `NV12` or `P010`.
fn source_picture(spec: &ClipSpec, index: u32) -> Vec<u8> {
    let (width, height) = (spec.width, spec.height);
    let mut bytes = Vec::with_capacity((width * height * 3) as usize);
    let mut push = |value: u32| {
        if spec.ten_bit {
            bytes.extend_from_slice(&((value as u16) << 6).to_le_bytes());
        } else {
            bytes.push((value >> 2) as u8);
        }
    };
    for y in 0..height {
        for x in 0..width {
            let (moved, box_x) = (x + index * 3, index * 9 % width);
            let texture = ((moved * 7) ^ (y * 5)) & 63;
            let in_box = x >= box_x && x < box_x + 64 && (40..120).contains(&y);
            push(if in_box {
                860
            } else {
                120 + (moved * 600 / (width * 2) + y * 200 / height) % 700 + texture
            });
        }
    }
    for y in 0..height / 2 {
        for x in 0..width / 2 {
            push(400 + (x + index * 2) * 200 / width);
            push(620 - y * 200 / height);
        }
    }
    bytes
}

/// Encodes `spec` with the first hardware HEVC encoder that takes it.
fn encode(spec: &ClipSpec) -> Option<Vec<Unit>> {
    let _runtime = Runtime::open().ok()?;
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: if spec.ten_bit {
            MFVideoFormat_P010
        } else {
            MFVideoFormat_NV12
        },
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_HEVC,
    };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0;
    // SAFETY: the array MFTEnumEx allocates is read once, every element taken, and freed.
    let candidates: Vec<IMFActivate> = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut list,
            &mut count,
        )
        .ok()?;
        if list.is_null() {
            return None;
        }
        let found = std::slice::from_raw_parts_mut(list, count as usize)
            .iter_mut()
            .filter_map(Option::take)
            .collect();
        CoTaskMemFree(Some(list.cast()));
        found
    };
    candidates.into_iter().find_map(|activate| {
        // SAFETY: the transform lives on this thread and is shut down before the runtime.
        unsafe {
            let transform: IMFTransform = activate.ActivateObject().ok()?;
            let result = encode_with(&transform, spec);
            let _ = activate.ShutdownObject();
            match result {
                Ok(units) => Some(units),
                Err(error) => {
                    eprintln!("an HEVC encoder refused the clip: {error}");
                    None
                }
            }
        }
    })
}

/// Turns the BT.2020 PQ description (9, 16, 9) of the sequence into HLG (9, 18, 9), which the encoder does not write.
fn pq_to_hlg(unit: &mut [u8]) {
    let window = |unit: &[u8], at: usize| {
        (at..at + 24).fold(0u32, |value, bit| {
            (value << 1) | u32::from((unit[bit / 8] >> (7 - bit % 8)) & 1)
        })
    };
    let head = unit.len().min(200) * 8;
    if let Some(at) = (0..head.saturating_sub(24)).find(|&at| window(unit, at) == 0x09_10_09) {
        let bit = at + 14;
        unit[bit / 8] |= 1 << (7 - bit % 8);
    }
}

unsafe fn encode_with(
    transform: &IMFTransform,
    spec: &ClipSpec,
) -> windows::core::Result<Vec<Unit>> {
    // SAFETY: plain Media Foundation calls on the thread that made the transform.
    unsafe {
        transform
            .GetAttributes()?
            .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        let base = |subtype| -> windows::core::Result<IMFMediaType> {
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            kind.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
            let size = (u64::from(spec.width) << 32) | u64::from(spec.height);
            kind.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            kind.SetUINT64(&MF_MT_FRAME_RATE, (30 << 32) | 1)?;
            kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            if spec.transfer.is_some() {
                kind.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_2084.0 as u32)?;
                kind.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT2020.0 as u32)?;
                kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT2020_10.0 as u32)?;
            }
            Ok(kind)
        };
        let output = base(MFVideoFormat_HEVC)?;
        output.SetUINT32(&MF_MT_AVG_BITRATE, spec.width * spec.height * 4)?;
        output.SetUINT32(&MF_MT_MPEG2_PROFILE, if spec.ten_bit { 2 } else { 1 })?;
        let codec: ICodecAPI = transform.cast()?;
        let _ = codec.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(spec.gop));
        transform.SetOutputType(0, &output, 0)?;
        transform.SetInputType(
            0,
            &base(if spec.ten_bit {
                MFVideoFormat_P010
            } else {
                MFVideoFormat_NV12
            })?,
            0,
        )?;
        let events: IMFMediaEventGenerator = transform.cast()?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        let mut units = Vec::new();
        let mut fed = 0;
        loop {
            let event = events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))?;
            let kind = event.GetType()?;
            if kind == METransformNeedInput.0 as u32 {
                if fed == spec.pictures {
                    continue;
                }
                let bytes = source_picture(spec, fed);
                let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
                let mut data = std::ptr::null_mut();
                buffer.Lock(&mut data, None, None)?;
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
                buffer.Unlock()?;
                buffer.SetCurrentLength(bytes.len() as u32)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(i64::from(fed) * FRAME)?;
                sample.SetSampleDuration(FRAME)?;
                transform.ProcessInput(0, &sample, 0)?;
                fed += 1;
                if fed == spec.pictures {
                    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
                    transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
                }
            } else if kind == METransformHaveOutput.0 as u32 {
                let mut slot = MFT_OUTPUT_DATA_BUFFER::default();
                let mut status = 0;
                let result =
                    transform.ProcessOutput(0, std::slice::from_mut(&mut slot), &mut status);
                let sample = std::mem::ManuallyDrop::into_inner(slot.pSample);
                drop(std::mem::ManuallyDrop::into_inner(slot.pEvents));
                match result {
                    Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        let changed = transform.GetOutputAvailableType(0, 0)?;
                        transform.SetOutputType(0, &changed, 0)?;
                        continue;
                    }
                    result => result?,
                }
                let Some(sample) = sample else { continue };
                let buffer = sample.ConvertToContiguousBuffer()?;
                let (mut data, mut length) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut data, None, Some(&mut length))?;
                let mut bytes = std::slice::from_raw_parts(data, length as usize).to_vec();
                buffer.Unlock()?;
                let keyframe = is_keyframe(&bytes);
                if keyframe && !hevc::has_parameter_sets(&bytes) {
                    let kind = transform.GetOutputCurrentType(0)?;
                    let size = kind.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)?;
                    let mut sets = vec![0; size as usize];
                    kind.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut sets, None)?;
                    sets.append(&mut bytes);
                    bytes = sets;
                }
                if spec.transfer == Some(18) {
                    pq_to_hlg(&mut bytes);
                }
                units.push(Unit {
                    pts: sample.GetSampleTime()?,
                    data: bytes,
                    keyframe,
                });
            } else if kind == METransformDrainComplete.0 as u32 {
                return Ok(units);
            }
        }
    }
}

fn config(spec: &ClipSpec) -> VodConfig {
    VodConfig {
        codec: VideoCodec::Hevc,
        width: Some(spec.width),
        height: Some(spec.height),
        extra_data: Vec::new(),
    }
}

/// Decodes `units` and gives the pictures as they come out.
fn play(decoder: &mut VodDecoder, units: &[Unit]) -> Vec<(i64, Picture)> {
    let mut shown = Vec::new();
    for unit in units {
        shown.extend(
            decoder
                .decode(&unit.data, unit.pts, unit.keyframe)
                .expect("decode"),
        );
    }
    shown.extend(decoder.finish().expect("finish"));
    shown
}

fn times(pictures: &[(i64, Picture)]) -> Vec<i64> {
    pictures.iter().map(|(pts, _)| *pts).collect()
}

/// The largest difference between two pictures.
fn distance(a: &Picture, b: &Picture) -> u8 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let (a, b) = (a.materialize().unwrap(), b.materialize().unwrap());
    assert_eq!(a.len(), b.len());
    let pairs = a.iter().zip(b.iter());
    pairs.map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0)
}

/// The worst difference of any picture of two runs with the same pictures at the same times.
fn worst(a: &[(i64, Picture)], b: &[(i64, Picture)]) -> u8 {
    assert_eq!(times(a), times(b));
    a.iter()
        .zip(b)
        .map(|((_, a), (_, b))| distance(a, b))
        .max()
        .unwrap_or(0)
}

/// The hardware graphics cards of this PC.
fn adapters() -> Vec<(u64, String)> {
    // SAFETY: enumeration with stack locals.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            return Vec::new();
        };
        (0..)
            .map_while(|index| factory.EnumAdapters1(index).ok())
            .filter_map(|adapter| adapter.GetDesc1().ok())
            .filter(|desc| desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .map(|desc| {
                let luid = desc.AdapterLuid;
                let name = String::from_utf16_lossy(&desc.Description);
                (
                    (u64::from(luid.HighPart as u32) << 32) | u64::from(luid.LowPart),
                    name.trim_end_matches('\0').to_owned(),
                )
            })
            .collect()
    }
}

/// Opens our decoder on one card, or says why not.
fn direct(spec: &ClipSpec, luid: u64, name: &str) -> Option<VodDecoder> {
    match only(true, || VodDecoder::new_gpu(config(spec), Some(luid))) {
        Ok(decoder) => {
            assert_eq!(decoder.backend_name(), "D3D11");
            assert_eq!(decoder.backend(), Backend::Hardware);
            Some(decoder)
        }
        Err(error) => {
            eprintln!("{name}: {error}");
            None
        }
    }
}

fn extension(spec: &ClipSpec) -> Option<VodDecoder> {
    let decoder = only(false, || VodDecoder::new(config(spec)));
    decoder
        .inspect_err(|error| eprintln!("nothing to compare with: {error}"))
        .ok()
}

fn slice_kinds(units: &[Unit]) -> Vec<u8> {
    let kinds = units.iter().flat_map(|unit| h264::nals(&unit.data));
    kinds
        .filter_map(nal_type)
        .filter(|kind| *kind < 32)
        .collect()
}

/// `transfer_characteristics` as the stream itself says it.
fn transfer_of(units: &[Unit]) -> Option<u8> {
    let sps = h264::nals(&units[0].data)
        .into_iter()
        .find(|nal| nal_type(nal) == Some(NAL_SPS))?;
    Sps::parse(sps)?.signal?.transfer
}

/// Plays `spec` on every card and compares with the extension; `allowed` is the largest difference of a sample.
fn compare(spec: ClipSpec, allowed: u8) {
    let Some(units) = encode(&spec) else {
        eprintln!("no HEVC encoder for this clip; nothing to decode");
        return;
    };
    assert_eq!(units.len(), spec.pictures as usize);
    if spec.transfer.is_some() {
        assert_eq!(transfer_of(&units), spec.transfer);
    }
    eprintln!(
        "{}x{} 10-bit {} transfer {:?} slice types {:?}",
        spec.width,
        spec.height,
        spec.ten_bit,
        transfer_of(&units),
        slice_kinds(&units)
    );
    let expected = extension(&spec).map(|mut decoder| {
        let shown = play(&mut decoder, &units);
        eprintln!("extension: {}", decoder.backend_name());
        shown
    });
    for (luid, name) in adapters() {
        let Some(mut decoder) = direct(&spec, luid, &name) else {
            continue;
        };
        let shown = play(&mut decoder, &units);
        let on_card = shown.iter().filter(|(_, p)| p.is_gpu()).count();
        eprintln!("{name}: {} pictures, {on_card} shared", shown.len());
        let in_order: Vec<i64> = (0..i64::from(spec.pictures)).map(|i| i * FRAME).collect();
        assert_eq!(times(&shown), in_order, "{name}");
        assert!(
            shown
                .iter()
                .all(|(_, p)| (p.width, p.height) == (spec.width, spec.height))
        );
        // Eight shared textures, held all at once here; the rest comes through memory.
        assert_eq!(on_card, 8, "{name}");
        if let Some(expected) = &expected {
            let worst = worst(&shown, expected);
            eprintln!("{name}: {worst} levels from the extension at most");
            assert!(worst <= allowed, "{name}: {worst}");
        }

        // A seek: from the second keyframe on, the pictures are the same as in one go.
        let Some(key) = units.iter().skip(1).position(|unit| unit.keyframe) else {
            continue;
        };
        let (key, start) = (key + 1, units[key + 1].pts);
        decoder.flush().expect("flush");
        let mut again = play(&mut decoder, &units[key..]);
        again.retain(|(pts, _)| *pts >= start);
        let tail: Vec<_> = shown
            .iter()
            .filter(|(pts, _)| *pts >= start)
            .cloned()
            .collect();
        assert_eq!(worst(&again, &tail), 0, "{name} after a seek");
    }
}

#[test]
fn main_profile_matches_the_extension() {
    compare(ClipSpec::default(), 0);
}

/// `rangeTabLps`, table 9-46, from the first state that [`Cabac`] can be in.
const LEAST_RANGE: [[u32; 4]; 56] = [
    [100, 122, 144, 166],
    [95, 116, 137, 158],
    [90, 110, 130, 150],
    [85, 104, 123, 142],
    [81, 99, 117, 135],
    [77, 94, 111, 128],
    [73, 89, 105, 122],
    [69, 85, 100, 116],
    [66, 80, 95, 110],
    [62, 76, 90, 104],
    [59, 72, 86, 99],
    [56, 69, 81, 94],
    [53, 65, 77, 89],
    [51, 62, 73, 85],
    [48, 59, 69, 80],
    [46, 56, 66, 76],
    [43, 53, 63, 72],
    [41, 50, 59, 69],
    [39, 48, 56, 65],
    [37, 45, 54, 62],
    [35, 43, 51, 59],
    [33, 41, 48, 56],
    [32, 39, 46, 53],
    [30, 37, 43, 50],
    [29, 35, 41, 48],
    [27, 33, 39, 45],
    [26, 31, 37, 43],
    [24, 30, 35, 41],
    [23, 28, 33, 39],
    [22, 27, 32, 37],
    [21, 26, 30, 35],
    [20, 24, 29, 33],
    [19, 23, 27, 31],
    [18, 22, 26, 30],
    [17, 21, 25, 28],
    [16, 20, 23, 27],
    [15, 19, 22, 25],
    [14, 18, 21, 24],
    [14, 17, 20, 23],
    [13, 16, 19, 22],
    [12, 15, 18, 21],
    [12, 14, 17, 20],
    [11, 14, 16, 19],
    [11, 13, 15, 18],
    [10, 12, 15, 17],
    [10, 12, 14, 16],
    [9, 11, 13, 15],
    [9, 11, 12, 14],
    [8, 10, 12, 14],
    [8, 9, 11, 13],
    [7, 9, 11, 12],
    [7, 9, 10, 12],
    [7, 8, 10, 11],
    [6, 8, 9, 11],
    [6, 7, 9, 10],
    [6, 7, 8, 9],
];
const FIRST_STATE: usize = 7;

/// The arithmetic encoder of 9.3.4 for bins that all have their more probable value.
struct Cabac {
    low: u32,
    range: u32,
    started: bool,
    outstanding: u32,
}

impl Cabac {
    fn new() -> Self {
        Self {
            low: 0,
            range: 510,
            started: false,
            outstanding: 0,
        }
    }

    fn likely(&mut self, w: &mut Writer, state: &mut usize) {
        self.range -= LEAST_RANGE[*state - FIRST_STATE][(self.range >> 6) as usize & 3];
        *state = (*state + 1).min(62);
        self.renormalize(w);
    }

    fn end(&mut self, w: &mut Writer, end: bool) {
        self.range -= 2;
        if end {
            self.low += self.range;
            self.range = 2;
        }
        self.renormalize(w);
        if end {
            // The bit after these two is the stop bit, or the one before the samples.
            self.put(w, (self.low >> 9) & 1);
            w.bits((self.low >> 8) & 1, 1);
        }
    }

    fn renormalize(&mut self, w: &mut Writer) {
        while self.range < 256 {
            if self.low >= 512 {
                self.low -= 512;
                self.put(w, 1);
            } else if self.low >= 256 {
                self.low -= 256;
                self.outstanding += 1;
            } else {
                self.put(w, 0);
            }
            self.range <<= 1;
            self.low <<= 1;
        }
    }

    fn put(&mut self, w: &mut Writer, bit: u32) {
        if std::mem::replace(&mut self.started, true) {
            w.bits(bit, 1);
        }
        for _ in 0..std::mem::take(&mut self.outstanding) {
            w.bits(1 - bit, 1);
        }
    }
}

/// 9.3.2.2 at QP 51, for a context whose more probable value is then 1.
fn first_state(init: i32) -> usize {
    let (slope, offset) = ((init >> 4) * 5 - 45, ((init & 15) << 3) - 16);
    (((slope * 51) >> 4) + offset).clamp(1, 126) as usize - 64
}

const WRITTEN: (usize, usize) = (256, 144);
const BLOCK: usize = 16;

/// `profile_tier_level()` of Main at level 4.
fn write_profile(w: &mut Writer) {
    w.bits(1, 8).bits(1 << 30, 32).bits(0, 32).bits(0, 16);
    w.bits(120, 8);
}

/// Parameter sets for 16x16 blocks, sample values without coding, no filters and two pictures of reordering.
fn written_parameter_sets() -> Vec<u8> {
    let mut vps = Writer::default();
    vps.bits(0, 4).bits(3, 2).bits(0, 6).bits(0, 3).flag(true);
    vps.bits(0xffff, 16);
    write_profile(&mut vps);
    vps.flag(true).ue(4).ue(2).ue(0);
    vps.bits(0, 6).ue(0).flag(false).flag(false);

    let mut sps = Writer::default();
    sps.bits(0, 4).bits(0, 3).flag(true);
    write_profile(&mut sps);
    sps.ue(0).ue(1).ue(WRITTEN.0 as u32).ue(WRITTEN.1 as u32);
    sps.flag(false).ue(0).ue(0).ue(4);
    sps.flag(true).ue(4).ue(2).ue(0);
    sps.ue(1).ue(0).ue(0).ue(2).ue(0).ue(0);
    sps.flag(false).flag(false).flag(false);
    sps.flag(true).bits(7, 4).bits(7, 4).ue(1).ue(0).flag(true);
    sps.ue(0).flag(false).flag(false).flag(false);
    sps.flag(false).flag(false);

    let mut pps = Writer::default();
    pps.ue(0).ue(0).flag(false).flag(false).bits(0, 3);
    pps.flag(false).flag(false).ue(0).ue(0).se(25);
    pps.flag(false).flag(false).flag(false).se(0).se(0);
    pps.flag(false).flag(false).flag(false).flag(false);
    pps.flag(false).flag(false).flag(false);
    pps.flag(true).flag(false).flag(true);
    pps.flag(false).flag(false).ue(0).flag(false).flag(false);
    let sets = [(NAL_VPS, vps), (NAL_SPS, sps), (NAL_PPS, pps)];
    let nals = sets.iter().map(|(kind, w)| annex_b(&w.nal(*kind)));
    nals.collect::<Vec<_>>().concat()
}

fn annex_b(nal: &[u8]) -> Vec<u8> {
    [&[0, 0, 0, 1], nal].concat()
}

/// One picture. With `samples` (tight NV12) it holds them as they are; without, every block is skipped and becomes the
/// rounded mean of the nearest reference before and the nearest after.
fn written_slice(kind: u8, poc: u32, references: &ShortTermSet, samples: Option<&[u8]>) -> Vec<u8> {
    let mut w = Writer::default();
    w.flag(true);
    if (16..24).contains(&kind) {
        w.flag(false);
    }
    w.ue(0).ue(if samples.is_some() { 2 } else { 0 });
    if kind != NAL_IDR_N_LP {
        w.bits(poc, 8).flag(false);
        write_set(&mut w, references);
    }
    if samples.is_none() {
        w.flag(false).flag(false).ue(4);
    }
    w.se(0).flag(true).align();

    let (width, height) = WRITTEN;
    let mut cabac = Cabac::new();
    let mut part_mode = first_state(184);
    let mut skip = [197, 185, 201].map(first_state);
    for y in (0..height).step_by(BLOCK) {
        for x in (0..width).step_by(BLOCK) {
            if let Some(samples) = samples {
                cabac.likely(&mut w, &mut part_mode);
                cabac.end(&mut w, true);
                w.flag(true).align();
                for row in y..y + BLOCK {
                    for sample in &samples[row * width + x..][..BLOCK] {
                        w.bits(u32::from(*sample), 8);
                    }
                }
                for plane in 0..2 {
                    for row in y / 2..(y + BLOCK) / 2 {
                        let line = &samples[(height + row) * width + x..][..BLOCK];
                        for sample in line.iter().skip(plane).step_by(2) {
                            w.bits(u32::from(*sample), 8);
                        }
                    }
                }
                cabac = Cabac::new();
            } else {
                let context = usize::from(x > 0) + usize::from(y > 0);
                cabac.likely(&mut w, &mut skip[context]);
            }
            cabac.end(&mut w, x + BLOCK == width && y + BLOCK == height);
        }
    }
    annex_b(&w.nal(kind))
}

/// Two groups of B pictures around an open keyframe, in decoding order, and what each picture shows (tight NV12).
fn written_clip() -> (Vec<Unit>, Vec<(i64, Vec<u8>)>) {
    const TRAIL_N: u8 = 0;
    const TRAIL_R: u8 = 1;
    // Type, order count, references before and after with whether this picture uses them.
    type Row = (u8, i32, &'static [(i32, bool)], &'static [(i32, bool)]);
    let rows: [Row; 11] = [
        (NAL_IDR_N_LP, 0, &[], &[]),
        (TRAIL_R, 4, &[(-4, true)], &[]),
        (TRAIL_R, 2, &[(-2, true)], &[(2, true)]),
        (TRAIL_N, 1, &[(-1, true)], &[(1, true), (3, false)]),
        (TRAIL_N, 3, &[(-1, true)], &[(1, true)]),
        (NAL_CRA_NUT, 8, &[(-4, false)], &[]),
        (NAL_RASL_R, 6, &[(-2, true)], &[(2, true)]),
        (NAL_RASL_N, 5, &[(-1, true)], &[(1, true), (3, false)]),
        (NAL_RASL_N, 7, &[(-1, true)], &[(1, true)]),
        (TRAIL_R, 12, &[(-4, true)], &[]),
        (TRAIL_N, 10, &[(-2, true)], &[(2, true)]),
    ];
    let mut noise = Noise(0x1357_9bdf_2468_ace1);
    let mut shown: Vec<(i64, Vec<u8>)> = Vec::new();
    let mut units = Vec::new();
    for (kind, poc, before, after) in rows {
        let coded = matches!(poc, 0 | 4 | 8 | 12);
        let picture: Vec<u8> = if coded {
            (0..WRITTEN.0 * WRITTEN.1 * 3 / 2)
                .map(|_| (16 + noise.next() % 220) as u8)
                .collect()
        } else {
            let reference = |delta: i32| {
                let at = i64::from(poc + delta) * FRAME;
                &shown.iter().find(|(pts, _)| *pts == at).unwrap().1
            };
            let pairs = reference(before[0].0).iter().zip(reference(after[0].0));
            pairs
                .map(|(a, b)| (u16::from(*a) + u16::from(*b)).div_ceil(2) as u8)
                .collect()
        };
        let references = ShortTermSet {
            before: before.to_vec(),
            after: after.to_vec(),
        };
        let keyframe = matches!(kind, NAL_IDR_N_LP | NAL_CRA_NUT);
        let mut data = if keyframe {
            written_parameter_sets()
        } else {
            Vec::new()
        };
        let samples = coded.then_some(picture.as_slice());
        data.extend(written_slice(kind, poc as u32, &references, samples));
        let pts = i64::from(poc) * FRAME;
        units.push(Unit {
            pts,
            data,
            keyframe,
        });
        shown.push((pts, picture));
    }
    shown.sort_by_key(|(pts, _)| *pts);
    (units, shown)
}

fn written_spec() -> ClipSpec {
    ClipSpec {
        width: WRITTEN.0 as u32,
        height: WRITTEN.1 as u32,
        ..ClipSpec::default()
    }
}

fn assert_shown(name: &str, shown: &[(i64, Picture)], expected: &[(i64, Vec<u8>)]) {
    let due: Vec<i64> = expected.iter().map(|(pts, _)| *pts).collect();
    assert_eq!(times(shown), due, "{name}");
    for ((pts, picture), (_, bytes)) in shown.iter().zip(expected) {
        let picture = picture.nv12_bytes().expect("NV12");
        assert!(*picture == **bytes, "{name}: picture {}", pts / FRAME);
    }
}

#[test]
fn b_pictures_and_open_groups_show_what_was_written() {
    let (units, expected) = written_clip();
    let spec = written_spec();
    if let Some(mut decoder) = extension(&spec) {
        let shown = play(&mut decoder, &units);
        assert_shown(decoder.backend_name(), &shown, &expected);
    }
    for (luid, name) in adapters() {
        let Some(mut decoder) = direct(&spec, luid, &name) else {
            continue;
        };
        let shown = play(&mut decoder, &units);
        eprintln!("{name}: {} pictures", shown.len());
        assert_shown(&name, &shown, &expected);

        // From the open keyframe on, the pictures that need the group before it are left out.
        decoder.flush().expect("flush");
        let shown = play(&mut decoder, &units[5..]);
        let after: Vec<_> = expected
            .iter()
            .filter(|(pts, _)| *pts >= 8 * FRAME)
            .cloned()
            .collect();
        assert_shown(&name, &shown, &after);
    }
}

#[test]
fn ten_bit_matches_the_extension() {
    let spec = ClipSpec {
        ten_bit: true,
        ..ClipSpec::default()
    };
    // Both round ten bits to eight, each in its own way.
    compare(spec, 1);
}

#[test]
fn hdr_matches_the_extension() {
    for transfer in [16, 18] {
        let spec = ClipSpec {
            ten_bit: true,
            transfer: Some(transfer),
            pictures: 13,
            ..ClipSpec::default()
        };
        // The curves come from tables on one side and are computed on the other.
        compare(spec, 3);
    }
}

#[test]
fn live_hevc_plays_without_the_extension() {
    let spec = ClipSpec {
        gop: 64,
        ..ClipSpec::default()
    };
    let Some(units) = encode(&spec) else {
        return;
    };
    for (luid, name) in adapters() {
        only(true, || {
            let Ok(mut decoder) = LiveDecoder::new_live_gpu(VideoCodec::Hevc, Some(luid)) else {
                eprintln!("{name}: no live HEVC decoder");
                return;
            };
            assert_eq!(
                decoder.decode(&units[1].data).err(),
                Some(DecodeError::NeedKeyframe)
            );
            for unit in &units {
                match decoder.decode(&unit.data) {
                    // Every access unit gives its picture at once.
                    Ok(picture) => assert!(picture.is_some_and(|p| p.is_gpu())),
                    Err(error) => {
                        assert!(!decoder.uses_d3d11(), "{name}: {error}");
                        return;
                    }
                }
            }
            assert_eq!(decoder.backend_name(), "HEVC/D3D11");
        });
    }
}

#[test]
fn damaged_clips_never_panic_and_recover_at_a_keyframe() {
    damage(written_spec(), &written_clip().0);
    let spec = ClipSpec {
        width: 320,
        height: 240,
        ..ClipSpec::default()
    };
    if let Some(units) = encode(&spec) {
        damage(spec, &units);
    }
}

fn damage(spec: ClipSpec, units: &[Unit]) {
    let mut noise = Noise(0xfeed_5eed_1234_4321);
    for (luid, name) in adapters() {
        let Some(mut decoder) = direct(&spec, luid, &name) else {
            continue;
        };
        for round in 0..6 {
            for unit in units {
                let mut data = unit.data.clone();
                match (round + noise.next()) % 5 {
                    // Bits flipped near the headers or anywhere.
                    0 => {
                        for _ in 0..1 + noise.next() % 6 {
                            let end = if round % 2 == 0 {
                                data.len()
                            } else {
                                data.len().min(90)
                            };
                            let at = 4 + noise.next() % (end - 4);
                            data[at] ^= 1 << (noise.next() % 8);
                        }
                    }
                    1 => data.truncate(1 + noise.next() % data.len()),
                    // A lost packet.
                    2 => continue,
                    _ => {}
                }
                let _ = decoder.decode(&data, unit.pts, unit.keyframe);
            }
            let _ = decoder.finish();
        }
        decoder.flush().expect("flush");
        let shown = play(&mut decoder, units);
        assert_eq!(shown.len(), units.len(), "{name}");
        let clean = direct(&spec, luid, &name).map(|mut decoder| play(&mut decoder, units));
        assert_eq!(
            worst(&shown, &clean.expect("a second decoder")),
            0,
            "{name}"
        );
    }
}

/// `PROCESS_MEMORY_COUNTERS_EX`.
#[repr(C)]
#[derive(Default)]
struct ProcessMemory {
    size: u32,
    page_faults: u32,
    values: [usize; 9],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn K32GetProcessMemoryInfo(
        process: *mut std::ffi::c_void,
        counters: *mut ProcessMemory,
        size: u32,
    ) -> i32;
}

/// Private bytes of this process and what it uses of the card's memory, in MB.
fn memory(luid: u64) -> (usize, usize) {
    let size = size_of::<ProcessMemory>() as u32;
    let mut counters = ProcessMemory {
        size,
        ..ProcessMemory::default()
    };
    let mut card = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
    // SAFETY: the structure has the layout and size the call expects; the rest are queries into stack locals.
    unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size);
        let wanted = windows::Win32::Foundation::LUID {
            LowPart: luid as u32,
            HighPart: (luid >> 32) as i32,
        };
        if let Ok(adapter) = CreateDXGIFactory1::<IDXGIFactory4>()
            .and_then(|factory| factory.EnumAdapterByLuid::<IDXGIAdapter3>(wanted))
        {
            let _ = adapter.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut card);
        }
    }
    (counters.values[8] >> 20, card.CurrentUsage as usize >> 20)
}

/// Decode time per 1080p picture and memory of both paths. Run by hand:
/// `cargo test --release -p dc-media hevc_1080p -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "a measurement"]
fn hevc_1080p_time_and_memory() {
    for ten_bit in [false, true] {
        let spec = ClipSpec {
            width: 1920,
            height: 1080,
            pictures: 60,
            ten_bit,
            transfer: ten_bit.then_some(16),
            gop: 30,
        };
        let Some(units) = encode(&spec) else {
            continue;
        };
        for (luid, name) in adapters() {
            for direct3d in [true, false] {
                let before = memory(luid);
                let started = Instant::now();
                let Ok(mut decoder) =
                    only(direct3d, || VodDecoder::new_gpu(config(&spec), Some(luid)))
                else {
                    continue;
                };
                let opened = started.elapsed();
                let mut first = None;
                let mut peak = before;
                let mut last = None;
                let mut spent = Duration::ZERO;
                for unit in &units {
                    let at = Instant::now();
                    let shown = decoder.decode(&unit.data, unit.pts, unit.keyframe).unwrap();
                    spent += at.elapsed();
                    if !shown.is_empty() {
                        first.get_or_insert(started.elapsed());
                        last = shown.into_iter().last();
                    }
                    let now = memory(luid);
                    peak = (peak.0.max(now.0), peak.1.max(now.1));
                }
                // Reading the last picture back waits for the card to finish everything.
                let at = Instant::now();
                assert!(last.is_some_and(|(_, picture)| picture.materialize().is_some()));
                let finished = spent + at.elapsed();
                let count = units.len() as u32;
                eprintln!(
                    "{name} {} 10-bit {ten_bit}: open {opened:?}, first picture {first:?}, call {:?} and finished \
                     {:?} per picture, memory +{} MB, on the card +{} MB",
                    decoder.backend_name(),
                    spent / count,
                    finished / count,
                    peak.0 - before.0,
                    peak.1 - before.1,
                );
            }
        }
    }
}
