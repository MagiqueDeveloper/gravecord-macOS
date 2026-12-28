//! HEVC sequence, picture and slice segment headers (ITU-T H.265 clause 7.3), as far as the graphics card's decoder
//! needs them: `hevc_d3d11.rs` hands the parsed values over and the card reads the slice data itself.
//!
//! The input comes from files of strangers. Every value is checked against the range the standard gives it before it is
//! used as a size or an index, and a header that ends early or breaks a range gives `None`.

use crate::h264::VideoSignal;
use crate::hevc::{self, Bits, NAL_PPS, NAL_SPS};

/// Slice segments of leading pictures that refer to pictures before their random access point (RASL_N, RASL_R).
pub(super) const NAL_RASL_N: u8 = 8;
pub(super) const NAL_RASL_R: u8 = 9;
const NAL_RADL_N: u8 = 6;
pub(super) const NAL_BLA_N_LP: u8 = 18;
/// The last type of the reserved random access range, whose slices carry `no_output_of_prior_pics_flag` too.
const NAL_RSV_IRAP_VCL23: u8 = 23;
pub(super) const NAL_EOS: u8 = 36;
pub(super) const NAL_EOB: u8 = 37;

/// Bytes of a slice NAL unit looked at for its header. What is read of it (up to the reference picture sets) takes at
/// most some 400 bytes with every list full.
const SLICE_HEADER_BYTES: usize = 1024;
/// The most pictures one reference picture set can name (the largest `sps_max_dec_pic_buffering_minus1` plus one).
const MAX_SET: usize = 16;

/// The two-byte NAL unit header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NalHeader {
    pub kind: u8,
    pub layer: u8,
    pub temporal_id: u8,
}

impl NalHeader {
    pub(super) fn read(nal: &[u8]) -> Option<Self> {
        let kind = hevc::nal_type(nal)?;
        Some(Self {
            kind,
            layer: ((nal[0] & 1) << 5) | (nal[1] >> 3),
            temporal_id: (nal[1] & 7).checked_sub(1)?,
        })
    }

    /// A slice segment of a picture type the standard defines.
    pub(super) fn is_slice(self) -> bool {
        self.kind <= NAL_RASL_R || self.is_irap()
    }

    pub(super) fn is_irap(self) -> bool {
        hevc::is_irap(self.kind)
    }

    pub(super) fn is_idr(self) -> bool {
        matches!(self.kind, hevc::NAL_IDR_W_RADL | hevc::NAL_IDR_N_LP)
    }

    pub(super) fn is_bla(self) -> bool {
        (hevc::NAL_BLA_W_LP..=NAL_BLA_N_LP).contains(&self.kind)
    }

    pub(super) fn is_rasl(self) -> bool {
        matches!(self.kind, NAL_RASL_N | NAL_RASL_R)
    }

    /// Whether the picture can be `prevTid0Pic` of a later one (8.3.1): in the lowest temporal layer, no leading
    /// picture, and a picture others of its sub-layer may refer to.
    pub(super) fn anchors_order_count(self) -> bool {
        let leading = (NAL_RADL_N..=NAL_RASL_R).contains(&self.kind);
        let sub_layer_non_reference = self.kind <= 14 && self.kind.is_multiple_of(2);
        self.temporal_id == 0 && !leading && !sub_layer_non_reference
    }
}

/// Scaling factors in the order of the bitstream (up-right diagonal), as `DXVA_Qmatrix_HEVC` takes them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ScalingLists {
    pub size4: [[u8; 16]; 6],
    pub size8: [[u8; 64]; 6],
    pub size16: [[u8; 64]; 6],
    pub size32: [[u8; 64]; 2],
    pub dc16: [u8; 6],
    pub dc32: [u8; 2],
}

/// Table 7-6, `matrixId` 0 to 2.
const DEFAULT_INTRA: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 16, 17, 16, 17, 18, //
    17, 18, 18, 17, 18, 21, 19, 20, 21, 20, 19, 21, 24, 22, 22, 24, //
    24, 22, 22, 24, 25, 25, 27, 30, 27, 25, 25, 29, 31, 35, 35, 31, //
    29, 36, 41, 44, 41, 36, 47, 54, 54, 47, 65, 70, 65, 88, 88, 115,
];
/// Table 7-6, `matrixId` 3 to 5.
const DEFAULT_INTER: [u8; 64] = [
    16, 16, 16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 17, 18, //
    18, 18, 18, 18, 18, 20, 20, 20, 20, 20, 20, 20, 24, 24, 24, 24, //
    24, 24, 24, 24, 25, 25, 25, 25, 25, 25, 25, 28, 28, 28, 28, 28, //
    28, 33, 33, 33, 33, 33, 41, 41, 41, 41, 54, 54, 54, 71, 71, 91,
];

impl Default for ScalingLists {
    fn default() -> Self {
        let large = std::array::from_fn(|id| if id < 3 { DEFAULT_INTRA } else { DEFAULT_INTER });
        Self {
            size4: [[16; 16]; 6],
            size8: large,
            size16: large,
            size32: [DEFAULT_INTRA, DEFAULT_INTER],
            dc16: [16; 6],
            dc32: [16; 2],
        }
    }
}

impl ScalingLists {
    /// `scaling_list_data()`, 7.3.4.
    fn read(bits: &mut Bits) -> Option<Self> {
        let default = Self::default();
        let mut lists = default.clone();
        for size in 0..4 {
            // The 32x32 lists are numbered 0 and 1 here; the syntax counts them 0 and 3.
            for id in 0..if size == 3 { 2usize } else { 6 } {
                if !bits.flag()? {
                    let delta = usize::try_from(bits.ue()?).ok()?;
                    let from = if delta == 0 { &default } else { &lists };
                    let source = id.checked_sub(delta)?;
                    match size {
                        0 => lists.size4[id] = from.size4[source],
                        1 => lists.size8[id] = from.size8[source],
                        2 => {
                            (lists.size16[id], lists.dc16[id]) =
                                (from.size16[source], from.dc16[source]);
                        }
                        _ => {
                            (lists.size32[id], lists.dc32[id]) =
                                (from.size32[source], from.dc32[source]);
                        }
                    }
                    continue;
                }
                let mut next = 8;
                if size > 1 {
                    next = se_in(bits, -7, 247)? + 8;
                    let dc = u8::try_from(next).ok()?;
                    if size == 2 {
                        lists.dc16[id] = dc;
                    } else {
                        lists.dc32[id] = dc;
                    }
                }
                let list: &mut [u8] = match size {
                    0 => &mut lists.size4[id],
                    1 => &mut lists.size8[id],
                    2 => &mut lists.size16[id],
                    _ => &mut lists.size32[id],
                };
                for factor in list {
                    next = (next + se_in(bits, -128, 127)? + 256) % 256;
                    *factor = u8::try_from(next).ok()?;
                }
            }
        }
        Some(lists)
    }
}

/// One `st_ref_pic_set()`: order count distances to the current picture and whether it refers to them itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ShortTermSet {
    /// Pictures shown before the current one, nearest first.
    pub before: Vec<(i32, bool)>,
    /// Pictures shown after it, nearest first.
    pub after: Vec<(i32, bool)>,
}

impl ShortTermSet {
    fn len(&self) -> usize {
        self.before.len() + self.after.len()
    }

    /// `st_ref_pic_set( stRpsIdx )`, 7.3.7. `sets` are the ones of the SPS read so far; `in_slice` is the set with
    /// index `num_short_term_ref_pic_sets` that a slice header carries. Gives the set and `NumDeltaPocs[ RefRpsIdx ]`
    /// of the set it was predicted from.
    fn read(bits: &mut Bits, sets: &[Self], in_slice: bool) -> Option<(Self, usize)> {
        if !sets.is_empty() && bits.flag()? {
            let distance = if in_slice {
                usize::try_from(bits.ue()?).ok()?.checked_add(1)?
            } else {
                1
            };
            let source = sets.get(sets.len().checked_sub(distance)?)?;
            let negative = bits.flag()?;
            let step = i32::try_from(ue_max(bits, (1 << 15) - 1)?).ok()? + 1;
            let step = if negative { -step } else { step };
            return Some((source.predict(bits, step)?, source.len()));
        }
        let (before, after) = (ue_max(bits, 16)?, ue_max(bits, 16)?);
        if (before + after) as usize > MAX_SET {
            return None;
        }
        let mut list = |count: u32, sign: i32| -> Option<Vec<(i32, bool)>> {
            let mut delta = 0;
            (0..count)
                .map(|_| {
                    delta += sign * (i32::try_from(ue_max(bits, (1 << 15) - 1)?).ok()? + 1);
                    Some((delta, bits.flag()?))
                })
                .collect()
        };
        let before = list(before, -1)?;
        let after = list(after, 1)?;
        Some((Self { before, after }, 0))
    }

    /// Inter prediction of a set (7-61 and 7-62): every distance of `self`, and `step` alone for the picture `self`
    /// belongs to, moves by `step`; what lands on zero falls out.
    fn predict(&self, bits: &mut Bits, step: i32) -> Option<Self> {
        // `(used_by_curr_pic_flag, use_delta_flag)` of the entries of `self`, `before` first, then of `step` itself.
        let mut flags = Vec::with_capacity(self.len() + 1);
        for _ in 0..=self.len() {
            let used = bits.flag()?;
            flags.push((used, used || bits.flag()?));
        }
        let (before_flags, rest) = flags.split_at(self.before.len());
        let (after_flags, own) = rest.split_at(self.after.len());
        let moved = |list: &[(i32, bool)], flags: &[(bool, bool)]| -> Vec<(i32, bool)> {
            list.iter()
                .zip(flags)
                .filter(|(_, (_, keep))| *keep)
                .map(|(&(delta, _), &(used, _))| (delta + step, used))
                .collect()
        };
        let before_moved = moved(&self.before, before_flags);
        let after_moved = moved(&self.after, after_flags);
        let own = own
            .first()
            .filter(|(_, keep)| *keep)
            .map(|&(used, _)| (step, used));
        let set = Self {
            before: after_moved
                .iter()
                .rev()
                .copied()
                .chain(own)
                .chain(before_moved.iter().copied())
                .filter(|(delta, _)| *delta < 0)
                .collect(),
            after: before_moved
                .iter()
                .rev()
                .copied()
                .chain(own)
                .chain(after_moved.iter().copied())
                .filter(|(delta, _)| *delta > 0)
                .collect(),
        };
        (set.len() <= MAX_SET).then_some(set)
    }
}

/// `pcm_enabled_flag` and what follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pcm {
    pub luma_depth_minus1: u8,
    pub chroma_depth_minus1: u8,
    pub log2_min_size_minus3: u8,
    pub log2_diff_max_min_size: u8,
    pub loop_filter_disabled: bool,
}

/// A sequence parameter set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Sps {
    pub id: u8,
    /// Main, Main 10 or Main Still Picture, or a stream that declares itself compatible with one of them.
    pub main_profile: bool,
    pub chroma_format_idc: u8,
    pub width: u32,
    pub height: u32,
    /// The conformance window: left, top, width, height in luma samples.
    pub crop: (u32, u32, u32, u32),
    pub luma_depth: u8,
    pub chroma_depth: u8,
    pub log2_max_poc_lsb: u8,
    /// Picture buffer limits of the highest temporal layer.
    pub max_dec_pic_buffering: u8,
    pub max_num_reorder: u8,
    /// `SpsMaxLatencyPictures`, when the stream limits it.
    pub max_latency: Option<u32>,
    pub log2_min_cb_minus3: u8,
    pub log2_diff_max_min_cb: u8,
    pub log2_min_tb_minus2: u8,
    pub log2_diff_max_min_tb: u8,
    pub max_transform_depth_inter: u8,
    pub max_transform_depth_intra: u8,
    /// The lists of the sequence when scaling lists are on; a PPS can replace them.
    pub scaling: Option<ScalingLists>,
    pub amp: bool,
    pub sao: bool,
    pub pcm: Option<Pcm>,
    pub short_term_sets: Vec<ShortTermSet>,
    /// `lt_ref_pic_poc_lsb_sps` and `used_by_curr_pic_lt_sps_flag`, when long-term pictures are on.
    pub long_term: Option<Vec<(u32, bool)>>,
    pub temporal_mvp: bool,
    pub strong_intra_smoothing: bool,
    pub signal: Option<VideoSignal>,
}

/// Exp-Golomb value of at most `max`.
fn ue_max(bits: &mut Bits, max: u32) -> Option<u32> {
    bits.ue().filter(|value| *value <= max)
}

fn ue_u8(bits: &mut Bits, max: u8) -> Option<u8> {
    u8::try_from(ue_max(bits, u32::from(max))?).ok()
}

/// Signed Exp-Golomb value between `min` and `max`.
fn se_in(bits: &mut Bits, min: i32, max: i32) -> Option<i32> {
    i32::try_from(bits.se()?)
        .ok()
        .filter(|value| (min..=max).contains(value))
}

fn se_i8(bits: &mut Bits, limit: i8) -> Option<i8> {
    i8::try_from(se_in(bits, -i32::from(limit), i32::from(limit))?).ok()
}

/// `Ceil( Log2( count ) )`: the bits an index below `count` takes.
fn index_bits(count: u32) -> u32 {
    count.max(1).next_power_of_two().trailing_zeros()
}

impl Sps {
    /// `seq_parameter_set_rbsp()`, 7.3.2.2, up to the VUI, whose colour description comes from [`hevc::sps_info`].
    pub(super) fn parse(nal: &[u8]) -> Option<Self> {
        if NalHeader::read(nal)?.kind != NAL_SPS {
            return None;
        }
        let mut bits = Bits::new(nal.get(2..)?);
        let bits = &mut bits;
        bits.skip(4)?; // sps_video_parameter_set_id
        let sub_layers_minus1 = bits.bits(3)?;
        let main_profile = {
            // The general profile starts after sps_temporal_id_nesting_flag: space, tier, idc, compatibility flags.
            let mut peek = bits.clone();
            peek.skip(1 + 3)?;
            let profile = peek.bits(5)?;
            let compatible = peek.bits(32)?;
            (1..=3).contains(&profile) || (1..=3).any(|idc| compatible >> (31 - idc) & 1 == 1)
        };
        bits.flag()?; // sps_temporal_id_nesting_flag
        hevc::skip_profile_tier_level(bits, sub_layers_minus1)?;
        let id = ue_u8(bits, 15)?;
        let chroma_format_idc = ue_u8(bits, 3)?;
        if chroma_format_idc == 3 {
            bits.flag()?; // separate_colour_plane_flag
        }
        let (width, height) = (ue_max(bits, 16_888)?, ue_max(bits, 16_888)?);
        let window = if bits.flag()? {
            [bits.ue()?, bits.ue()?, bits.ue()?, bits.ue()?]
        } else {
            [0; 4]
        };
        let (unit_x, unit_y) = match chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let left = window[0].checked_mul(unit_x)?;
        let top = window[2].checked_mul(unit_y)?;
        let crop_width = width
            .checked_sub(left)?
            .checked_sub(window[1].checked_mul(unit_x)?)?;
        let crop_height = height
            .checked_sub(top)?
            .checked_sub(window[3].checked_mul(unit_y)?)?;
        if crop_width == 0 || crop_height == 0 {
            return None;
        }
        let luma_depth = ue_u8(bits, 8)? + 8;
        let chroma_depth = ue_u8(bits, 8)? + 8;
        let log2_max_poc_lsb = ue_u8(bits, 12)? + 4;
        let all_layers = bits.flag()?;
        let mut limits = (0, 0, 0);
        for _ in if all_layers { 0 } else { sub_layers_minus1 }..=sub_layers_minus1 {
            limits = (ue_u8(bits, 15)?, bits.ue()?, bits.ue()?);
        }
        let (max_dec_minus1, max_num_reorder, latency_plus1) = limits;
        // A stream that claims to reorder more pictures than it keeps is held to what it keeps.
        let max_num_reorder = u8::try_from(max_num_reorder)
            .unwrap_or(u8::MAX)
            .min(max_dec_minus1);
        let log2_min_cb_minus3 = ue_u8(bits, 3)?;
        let log2_diff_max_min_cb = ue_u8(bits, 3)?;
        let log2_min_tb_minus2 = ue_u8(bits, 3)?;
        let log2_diff_max_min_tb = ue_u8(bits, 3)?;
        let (min_cb, min_tb) = (log2_min_cb_minus3 + 3, log2_min_tb_minus2 + 2);
        let ctb = min_cb + log2_diff_max_min_cb;
        if !(4..=6).contains(&ctb)
            || min_tb >= min_cb
            || min_tb + log2_diff_max_min_tb > ctb.min(5)
            || !width.is_multiple_of(1 << min_cb)
            || !height.is_multiple_of(1 << min_cb)
        {
            return None;
        }
        let max_transform_depth_inter = ue_u8(bits, ctb - min_tb)?;
        let max_transform_depth_intra = ue_u8(bits, ctb - min_tb)?;
        let scaling = if !bits.flag()? {
            None
        } else if bits.flag()? {
            Some(ScalingLists::read(bits)?)
        } else {
            Some(ScalingLists::default())
        };
        let amp = bits.flag()?;
        let sao = bits.flag()?;
        let pcm = if bits.flag()? {
            Some(Pcm {
                luma_depth_minus1: bits.bits(4)? as u8,
                chroma_depth_minus1: bits.bits(4)? as u8,
                log2_min_size_minus3: ue_u8(bits, 2)?,
                log2_diff_max_min_size: ue_u8(bits, 2)?,
                loop_filter_disabled: bits.flag()?,
            })
        } else {
            None
        };
        let mut short_term_sets = Vec::new();
        for _ in 0..ue_max(bits, 64)? {
            let set = ShortTermSet::read(bits, &short_term_sets, false)?.0;
            short_term_sets.push(set);
        }
        let long_term = if bits.flag()? {
            let mut list = Vec::new();
            for _ in 0..ue_max(bits, 32)? {
                list.push((bits.bits(u32::from(log2_max_poc_lsb))?, bits.flag()?));
            }
            Some(list)
        } else {
            None
        };
        Some(Self {
            id,
            main_profile,
            chroma_format_idc,
            width,
            height,
            crop: (left, top, crop_width, crop_height),
            luma_depth,
            chroma_depth,
            log2_max_poc_lsb,
            max_dec_pic_buffering: max_dec_minus1 + 1,
            max_num_reorder,
            max_latency: latency_plus1
                .checked_sub(1)
                .map(|increase| increase.saturating_add(u32::from(max_num_reorder))),
            log2_min_cb_minus3,
            log2_diff_max_min_cb,
            log2_min_tb_minus2,
            log2_diff_max_min_tb,
            max_transform_depth_inter,
            max_transform_depth_intra,
            scaling,
            amp,
            sao,
            pcm,
            short_term_sets,
            long_term,
            temporal_mvp: bits.flag()?,
            strong_intra_smoothing: bits.flag()?,
            signal: hevc::video_signal(nal),
        })
    }

    /// The picture size in coding tree blocks.
    fn size_in_ctbs(&self) -> (u32, u32) {
        let ctb = 1u32 << (self.log2_min_cb_minus3 + 3 + self.log2_diff_max_min_cb);
        (self.width.div_ceil(ctb), self.height.div_ceil(ctb))
    }
}

/// `tiles_enabled_flag` and what follows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Tiles {
    pub columns_minus1: u8,
    pub rows_minus1: u8,
    /// `column_width_minus1` and `row_height_minus1` of all but the last, when the tiles are not spaced evenly.
    pub sizes: Option<(Vec<u16>, Vec<u16>)>,
    pub loop_filter_across: bool,
}

/// A picture parameter set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pps {
    pub id: u8,
    pub sps_id: u8,
    pub dependent_slices: bool,
    pub output_flag_present: bool,
    pub extra_slice_header_bits: u8,
    pub sign_data_hiding: bool,
    pub cabac_init_present: bool,
    pub ref_idx_l0_minus1: u8,
    pub ref_idx_l1_minus1: u8,
    pub init_qp_minus26: i8,
    pub constrained_intra_pred: bool,
    pub transform_skip: bool,
    /// `diff_cu_qp_delta_depth`, when the quantizer changes within a picture.
    pub cu_qp_delta_depth: Option<u8>,
    pub cb_qp_offset: i8,
    pub cr_qp_offset: i8,
    pub slice_chroma_qp_offsets: bool,
    pub weighted_pred: bool,
    pub weighted_bipred: bool,
    pub transquant_bypass: bool,
    pub tiles: Option<Tiles>,
    pub entropy_sync: bool,
    pub loop_filter_across_slices: bool,
    pub deblocking_override: bool,
    pub deblocking_disabled: bool,
    pub beta_offset_div2: i8,
    pub tc_offset_div2: i8,
    pub scaling: Option<ScalingLists>,
    pub lists_modification: bool,
    pub log2_parallel_merge_minus2: u8,
    pub slice_header_extension: bool,
}

impl Pps {
    /// `pic_parameter_set_rbsp()`, 7.3.2.3, without its extensions, which no Main or Main 10 stream uses.
    pub(super) fn parse(nal: &[u8]) -> Option<Self> {
        if NalHeader::read(nal)?.kind != NAL_PPS {
            return None;
        }
        let mut bits = Bits::new(nal.get(2..)?);
        let bits = &mut bits;
        let id = ue_u8(bits, 63)?;
        let sps_id = ue_u8(bits, 15)?;
        let dependent_slices = bits.flag()?;
        let output_flag_present = bits.flag()?;
        let extra_slice_header_bits = bits.bits(3)? as u8;
        let sign_data_hiding = bits.flag()?;
        let cabac_init_present = bits.flag()?;
        let ref_idx_l0_minus1 = ue_u8(bits, 14)?;
        let ref_idx_l1_minus1 = ue_u8(bits, 14)?;
        // -( 26 + QpBdOffsetY ) to 25, with up to 8 bits more than 8.
        let init_qp_minus26 = i8::try_from(se_in(bits, -74, 25)?).ok()?;
        let constrained_intra_pred = bits.flag()?;
        let transform_skip = bits.flag()?;
        let cu_qp_delta_depth = if bits.flag()? {
            Some(ue_u8(bits, 3)?)
        } else {
            None
        };
        let cb_qp_offset = se_i8(bits, 12)?;
        let cr_qp_offset = se_i8(bits, 12)?;
        let slice_chroma_qp_offsets = bits.flag()?;
        let weighted_pred = bits.flag()?;
        let weighted_bipred = bits.flag()?;
        let transquant_bypass = bits.flag()?;
        let tiled = bits.flag()?;
        let entropy_sync = bits.flag()?;
        let tiles = if tiled {
            // Level 6.2 allows 20 columns and 22 rows, which is also what the DXVA structure has room for.
            let columns_minus1 = ue_u8(bits, 19)?;
            let rows_minus1 = ue_u8(bits, 21)?;
            let sizes = if bits.flag()? {
                None
            } else {
                let mut list = |count: u8| -> Option<Vec<u16>> {
                    (0..count).map(|_| u16::try_from(bits.ue()?).ok()).collect()
                };
                Some((list(columns_minus1)?, list(rows_minus1)?))
            };
            Some(Tiles {
                columns_minus1,
                rows_minus1,
                sizes,
                loop_filter_across: bits.flag()?,
            })
        } else {
            None
        };
        let loop_filter_across_slices = bits.flag()?;
        let mut deblocking = (false, false, 0, 0);
        if bits.flag()? {
            deblocking.0 = bits.flag()?;
            deblocking.1 = bits.flag()?;
            if !deblocking.1 {
                deblocking.2 = se_i8(bits, 6)?;
                deblocking.3 = se_i8(bits, 6)?;
            }
        }
        let scaling = if bits.flag()? {
            Some(ScalingLists::read(bits)?)
        } else {
            None
        };
        Some(Self {
            id,
            sps_id,
            dependent_slices,
            output_flag_present,
            extra_slice_header_bits,
            sign_data_hiding,
            cabac_init_present,
            ref_idx_l0_minus1,
            ref_idx_l1_minus1,
            init_qp_minus26,
            constrained_intra_pred,
            transform_skip,
            cu_qp_delta_depth,
            cb_qp_offset,
            cr_qp_offset,
            slice_chroma_qp_offsets,
            weighted_pred,
            weighted_bipred,
            transquant_bypass,
            tiles,
            entropy_sync,
            loop_filter_across_slices,
            deblocking_override: deblocking.0,
            deblocking_disabled: deblocking.1,
            beta_offset_div2: deblocking.2,
            tc_offset_div2: deblocking.3,
            scaling,
            lists_modification: bits.flag()?,
            log2_parallel_merge_minus2: ue_u8(bits, 4)?,
            slice_header_extension: bits.flag()?,
        })
    }

    /// Whether the set fits the sequence it is used with: tiles inside the picture, block sizes inside the tree block.
    pub(super) fn fits(&self, sps: &Sps) -> bool {
        let (columns, rows) = sps.size_in_ctbs();
        let tiles = self.tiles.as_ref().is_none_or(|tiles| {
            let inside = |count_minus1: u8, sizes: Option<&Vec<u16>>, whole: u32| {
                let explicit: u32 = sizes
                    .into_iter()
                    .flatten()
                    .map(|&size| u32::from(size) + 1)
                    .sum();
                u32::from(count_minus1) < whole && explicit < whole
            };
            inside(
                tiles.columns_minus1,
                tiles.sizes.as_ref().map(|sizes| &sizes.0),
                columns,
            ) && inside(
                tiles.rows_minus1,
                tiles.sizes.as_ref().map(|sizes| &sizes.1),
                rows,
            )
        });
        let ctb = sps.log2_min_cb_minus3 + 3 + sps.log2_diff_max_min_cb;
        tiles
            && self.log2_parallel_merge_minus2 + 2 <= ctb
            && self
                .cu_qp_delta_depth
                .is_none_or(|depth| depth <= sps.log2_diff_max_min_cb)
            && i32::from(self.init_qp_minus26) >= -(26 + 6 * (i32::from(sps.luma_depth) - 8))
    }
}

/// One entry of the long-term reference picture set of a slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LongTermRef {
    pub poc_lsb: u32,
    pub used: bool,
    /// `DeltaPocMsbCycleLt` when the header gives the full order count.
    pub msb_cycle: Option<u32>,
}

/// What the header of a picture's first slice segment says about the picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SliceHeader {
    pub output: bool,
    pub poc_lsb: u32,
    pub short_term: ShortTermSet,
    /// The bits of a reference picture set sent in the slice header itself, 0 when it names one of the SPS.
    pub short_term_bits: u16,
    /// `NumDeltaPocs[ RefRpsIdx ]` of the set that one was predicted from.
    pub short_term_source_len: u8,
    pub long_term: Vec<LongTermRef>,
}

/// `first_slice_segment_in_pic_flag`.
pub(super) fn starts_picture(nal: &[u8]) -> Option<bool> {
    nal.get(2).map(|byte| byte & 0x80 != 0)
}

/// `slice_pic_parameter_set_id` of the first slice segment of a picture.
pub(super) fn slice_pps_id(header: NalHeader, nal: &[u8]) -> Option<u8> {
    let mut bits = Bits::new(nal.get(2..nal.len().min(16))?);
    read_slice_start(header, &mut bits)
}

fn read_slice_start(header: NalHeader, bits: &mut Bits) -> Option<u8> {
    bits.flag()?; // first_slice_segment_in_pic_flag
    if (hevc::NAL_BLA_W_LP..=NAL_RSV_IRAP_VCL23).contains(&header.kind) {
        bits.flag()?; // no_output_of_prior_pics_flag
    }
    ue_u8(bits, 63)
}

impl SliceHeader {
    /// `slice_segment_header()`, 7.3.6.1, of the first slice segment of a picture, up to its reference picture sets.
    pub(super) fn parse(header: NalHeader, nal: &[u8], sps: &Sps, pps: &Pps) -> Option<Self> {
        let mut bits = Bits::new(nal.get(2..nal.len().min(SLICE_HEADER_BYTES))?);
        let bits = &mut bits;
        read_slice_start(header, bits)?;
        bits.skip(usize::from(pps.extra_slice_header_bits))?;
        ue_max(bits, 2)?; // slice_type
        let output = !pps.output_flag_present || bits.flag()?;
        let mut slice = Self {
            output,
            poc_lsb: 0,
            short_term: ShortTermSet::default(),
            short_term_bits: 0,
            short_term_source_len: 0,
            long_term: Vec::new(),
        };
        if header.is_idr() {
            return Some(slice);
        }
        slice.poc_lsb = bits.bits(u32::from(sps.log2_max_poc_lsb))?;
        let sets = &sps.short_term_sets;
        if !bits.flag()? {
            let start = bits.at;
            let (set, source_len) = ShortTermSet::read(bits, sets, true)?;
            slice.short_term = set;
            slice.short_term_bits = u16::try_from(bits.at - start).ok()?;
            slice.short_term_source_len = u8::try_from(source_len).ok()?;
        } else {
            let index = bits.bits(index_bits(u32::try_from(sets.len()).ok()?))?;
            slice.short_term = sets.get(usize::try_from(index).ok()?)?.clone();
        }
        if let Some(known) = &sps.long_term {
            let known_len = u32::try_from(known.len()).ok()?;
            let from_sps = if known.is_empty() {
                0
            } else {
                ue_max(bits, known_len)?
            };
            let own = ue_max(bits, 32)?;
            let mut cycle = 0u32;
            for i in 0..from_sps + own {
                let (poc_lsb, used) = if i < from_sps {
                    let index = bits.bits(index_bits(known_len))?;
                    *known.get(usize::try_from(index).ok()?)?
                } else {
                    (bits.bits(u32::from(sps.log2_max_poc_lsb))?, bits.flag()?)
                };
                let full = bits.flag()?;
                let delta = if full { bits.ue()? } else { 0 };
                // (7-52): the cycles add up within the entries of the SPS and within the slice's own.
                cycle = if i == 0 || i == from_sps {
                    delta
                } else {
                    cycle.wrapping_add(delta)
                };
                slice.long_term.push(LongTermRef {
                    poc_lsb,
                    used,
                    msb_cycle: full.then_some(cycle),
                });
            }
        }
        Some(slice)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// Writes headers bit by bit, as `Bits` reads them.
    #[derive(Default)]
    pub(in crate::decode) struct Writer(Vec<bool>);

    impl Writer {
        pub(in crate::decode) fn bits(&mut self, value: u32, count: u32) -> &mut Self {
            for shift in (0..count).rev() {
                self.0.push((value >> shift) & 1 == 1);
            }
            self
        }

        pub(in crate::decode) fn flag(&mut self, value: bool) -> &mut Self {
            self.bits(u32::from(value), 1)
        }

        pub(in crate::decode) fn ue(&mut self, value: u32) -> &mut Self {
            let code = value + 1;
            let len = 32 - code.leading_zeros();
            self.bits(0, len - 1).bits(code, len)
        }

        pub(in crate::decode) fn se(&mut self, value: i32) -> &mut Self {
            self.ue(if value > 0 {
                value as u32 * 2 - 1
            } else {
                value.unsigned_abs() * 2
            })
        }

        /// Zero bits up to the next whole byte.
        pub(in crate::decode) fn align(&mut self) -> &mut Self {
            self.0.resize(self.0.len().next_multiple_of(8), false);
            self
        }

        /// The NAL unit with its header, stop bit and emulation prevention bytes.
        pub(in crate::decode) fn nal(&self, kind: u8) -> Vec<u8> {
            let mut bits = self.0.clone();
            bits.push(true);
            let mut out = vec![kind << 1, 1];
            let mut zeros = 0;
            for chunk in bits.chunks(8) {
                let byte = (0..8).fold(0u8, |byte, i| {
                    (byte << 1) | u8::from(chunk.get(i).copied().unwrap_or(false))
                });
                if zeros >= 2 && byte <= 3 {
                    out.push(3);
                    zeros = 0;
                }
                zeros = if byte == 0 { zeros + 1 } else { 0 };
                out.push(byte);
            }
            out
        }
    }

    /// The parts of a test sequence that the tests vary.
    #[derive(Clone)]
    pub(in crate::decode) struct SpsSpec {
        pub width: u32,
        pub height: u32,
        pub profile: u32,
        pub depth: u32,
        pub buffering: u32,
        pub reorder: u32,
        pub latency_plus1: u32,
        pub sets: Vec<ShortTermSet>,
        pub long_term: Option<Vec<(u32, bool)>>,
        pub default_scaling: bool,
    }

    impl Default for SpsSpec {
        fn default() -> Self {
            Self {
                width: 1920,
                height: 1088,
                profile: 1,
                depth: 8,
                buffering: 5,
                reorder: 2,
                latency_plus1: 0,
                sets: Vec::new(),
                long_term: None,
                default_scaling: false,
            }
        }
    }

    impl SpsSpec {
        pub(in crate::decode) fn nal(&self) -> Vec<u8> {
            let mut w = Writer::default();
            w.bits(0, 4).bits(0, 3).bits(1, 1);
            w.bits(self.profile, 8).bits(1 << (31 - self.profile), 32);
            w.bits(0, 32).bits(0, 16).bits(120, 8);
            w.ue(0).ue(1).ue(self.width).ue(self.height);
            // 1088 coded lines show 1080.
            w.flag(self.height == 1088);
            if self.height == 1088 {
                w.ue(0).ue(0).ue(0).ue(4);
            }
            w.ue(self.depth - 8).ue(self.depth - 8).ue(4).flag(false);
            w.ue(self.buffering - 1)
                .ue(self.reorder)
                .ue(self.latency_plus1);
            w.ue(0).ue(3).ue(0).ue(3).ue(1).ue(1);
            w.flag(self.default_scaling);
            if self.default_scaling {
                w.flag(false);
            }
            w.flag(true).flag(true).flag(false);
            w.ue(self.sets.len() as u32);
            for (index, set) in self.sets.iter().enumerate() {
                if index > 0 {
                    w.flag(false);
                }
                write_set(&mut w, set);
            }
            w.flag(self.long_term.is_some());
            if let Some(list) = &self.long_term {
                w.ue(list.len() as u32);
                for &(lsb, used) in list {
                    w.bits(lsb, 8).flag(used);
                }
            }
            w.flag(true).flag(true).flag(false).flag(false);
            w.nal(NAL_SPS)
        }
    }

    /// An explicitly coded set, without the leading `inter_ref_pic_set_prediction_flag`.
    pub(in crate::decode) fn write_set(w: &mut Writer, set: &ShortTermSet) {
        w.ue(set.before.len() as u32).ue(set.after.len() as u32);
        for list in [&set.before, &set.after] {
            let mut last = 0i32;
            for &(delta, used) in list {
                w.ue((delta - last).unsigned_abs() - 1).flag(used);
                last = delta;
            }
        }
    }

    pub(in crate::decode) fn pps_nal(tiles: Option<(u32, u32, &[u32], &[u32])>) -> Vec<u8> {
        let mut w = Writer::default();
        w.ue(0).ue(0).flag(false).flag(false).bits(0, 3);
        w.flag(true).flag(false).ue(2).ue(0).se(-3);
        w.flag(false).flag(true).flag(true).ue(1).se(-2).se(3);
        w.flag(false).flag(true).flag(false).flag(false);
        w.flag(tiles.is_some()).flag(false);
        if let Some((columns, rows, widths, heights)) = tiles {
            w.ue(columns - 1).ue(rows - 1).flag(false);
            for size in widths.iter().chain(heights) {
                w.ue(size - 1);
            }
            w.flag(true);
        }
        w.flag(true).flag(true).flag(true).flag(false).se(-1).se(2);
        w.flag(false).flag(false).ue(0).flag(false).flag(false);
        w.nal(NAL_PPS)
    }

    #[test]
    fn sequence_and_picture_parameter_sets_read_back() {
        let spec = SpsSpec {
            sets: vec![
                ShortTermSet {
                    before: vec![(-1, true), (-3, false)],
                    after: vec![(2, true)],
                },
                ShortTermSet {
                    before: vec![(-4, true)],
                    after: Vec::new(),
                },
            ],
            long_term: Some(vec![(17, true)]),
            latency_plus1: 3,
            profile: 2,
            depth: 10,
            ..SpsSpec::default()
        };
        let sps = Sps::parse(&spec.nal()).expect("sps");
        assert!(sps.main_profile);
        assert_eq!((sps.width, sps.height), (1920, 1088));
        assert_eq!(sps.crop, (0, 0, 1920, 1080));
        assert_eq!((sps.luma_depth, sps.chroma_depth), (10, 10));
        assert_eq!((sps.max_dec_pic_buffering, sps.max_num_reorder), (5, 2));
        assert_eq!(sps.max_latency, Some(4));
        assert_eq!(sps.short_term_sets, spec.sets);
        assert_eq!(sps.long_term, spec.long_term);
        assert!(sps.amp && sps.sao && sps.temporal_mvp && sps.strong_intra_smoothing);
        assert_eq!(sps.scaling, None);

        let pps = Pps::parse(&pps_nal(Some((3, 2, &[10, 12], &[9])))).expect("pps");
        assert_eq!(pps.init_qp_minus26, -3);
        assert_eq!(pps.cu_qp_delta_depth, Some(1));
        assert_eq!((pps.cb_qp_offset, pps.cr_qp_offset), (-2, 3));
        assert_eq!((pps.beta_offset_div2, pps.tc_offset_div2), (-1, 2));
        assert_eq!(
            pps.tiles.as_ref().and_then(|tiles| tiles.sizes.clone()),
            Some((vec![9, 11], vec![8]))
        );
        assert!(pps.fits(&sps));
        // 1920x1088 is 30x17 tree blocks: explicit tiles must leave room for the last one.
        let wide = Pps::parse(&pps_nal(Some((3, 2, &[10, 20], &[9])))).expect("pps");
        assert!(!wide.fits(&sps));
    }

    #[test]
    fn a_predicted_reference_set_moves_the_distances_of_its_source() {
        // Source: -1 (used), -3 | 2 (used). Moved by -2: -3, -5 | 0 drops out, and the source's own picture is at -2.
        let source = ShortTermSet {
            before: vec![(-1, true), (-3, false)],
            after: vec![(2, true)],
        };
        let mut w = Writer::default();
        w.flag(true).flag(true).ue(1); // predicted, negative, abs_delta_rps 2
        w.flag(true); // -1 used
        w.flag(false).flag(true); // -3 kept, unused
        w.flag(true); // 2 used
        w.flag(true); // own used
        let nal = w.nal(NAL_SPS);
        let mut bits = Bits::new(&nal[2..]);
        let (set, source_len) =
            ShortTermSet::read(&mut bits, std::slice::from_ref(&source), false).expect("set");
        assert_eq!(set.before, [(-2, true), (-3, true), (-5, false)]);
        assert!(set.after.is_empty());
        assert_eq!(source_len, 3);

        // Moved by 4 instead, everything lands after the current picture, nearest first.
        let mut w = Writer::default();
        w.flag(true).flag(false).ue(3);
        w.flag(true).flag(true).flag(true).flag(true);
        let nal = w.nal(NAL_SPS);
        let (set, _) = ShortTermSet::read(&mut Bits::new(&nal[2..]), &[source], false).unwrap();
        assert!(set.before.is_empty());
        assert_eq!(set.after, [(1, true), (3, true), (4, true), (6, true)]);
    }

    #[test]
    fn scaling_lists_default_copy_and_code() {
        let mut w = Writer::default();
        for size in 0..4 {
            for id in 0..if size == 3 { 2 } else { 6 } {
                match (size, id) {
                    // 4x4 list 1 is coded: 9, then 9 more each time, wrapping at 256.
                    (0, 1) => {
                        w.flag(true);
                        for i in 0..16 {
                            w.se(if i == 0 { 1 } else { 9 });
                        }
                    }
                    // 4x4 list 3 copies list 1; 16x16 list 2 is coded with its own first coefficient.
                    (0, 3) => {
                        w.flag(false).ue(2);
                    }
                    (2, 2) => {
                        w.flag(true).se(12);
                        for _ in 0..64 {
                            w.se(0);
                        }
                    }
                    (2, 4) => {
                        w.flag(false).ue(2);
                    }
                    _ => {
                        w.flag(false).ue(0);
                    }
                }
            }
        }
        let nal = w.nal(NAL_SPS);
        let lists = ScalingLists::read(&mut Bits::new(&nal[2..])).expect("lists");
        let coded: [u8; 16] = std::array::from_fn(|i| (9 + 9 * i) as u8);
        assert_eq!(lists.size4[1], coded);
        assert_eq!(lists.size4[3], coded);
        assert_eq!(lists.size4[0], [16; 16]);
        assert_eq!((lists.dc16[2], lists.dc16[4]), (20, 20));
        assert_eq!(lists.size16[4], [20; 64]);
        assert_eq!(lists.size8[0], DEFAULT_INTRA);
        assert_eq!(lists.size32, [DEFAULT_INTRA, DEFAULT_INTER]);
        assert_eq!(lists.dc32, [16; 2]);
    }

    #[test]
    fn slice_headers_carry_order_counts_and_reference_sets() {
        let set = ShortTermSet {
            before: vec![(-2, true)],
            after: vec![(2, true)],
        };
        let sps = Sps::parse(
            &SpsSpec {
                sets: vec![set.clone(), ShortTermSet::default(), set.clone()],
                long_term: Some(vec![(5, true), (9, false)]),
                ..SpsSpec::default()
            }
            .nal(),
        )
        .unwrap();
        let pps = Pps::parse(&pps_nal(None)).unwrap();

        let mut w = Writer::default();
        w.flag(true).ue(0).ue(1).bits(77, 8);
        w.flag(false); // its own set
        w.flag(false); // coded explicitly
        write_set(&mut w, &set);
        w.ue(2).ue(1); // two of the SPS, one of its own
        w.bits(1, 1).flag(false);
        w.bits(0, 1).flag(true).ue(3);
        w.bits(200, 8).flag(true).flag(true).ue(1);
        w.flag(true).bits(0xffff, 16);
        let nal = w.nal(1);
        let header = NalHeader::read(&nal).unwrap();
        assert_eq!(starts_picture(&nal), Some(true));
        assert_eq!(slice_pps_id(header, &nal), Some(0));
        let slice = SliceHeader::parse(header, &nal, &sps, &pps).expect("slice");
        assert_eq!(slice.poc_lsb, 77);
        assert_eq!(slice.short_term, set);
        // Prediction flag, two counts of one, two distances with their flags.
        assert_eq!(slice.short_term_bits, 1 + 3 + 3 + 3 + 1 + 3 + 1);
        let lt = |poc_lsb, used, msb_cycle| LongTermRef {
            poc_lsb,
            used,
            msb_cycle,
        };
        assert_eq!(
            slice.long_term,
            [
                lt(9, false, None),
                lt(5, true, Some(3)),
                lt(200, true, Some(1))
            ]
        );

        // The third set of the SPS by its index takes no bits of its own.
        let mut w = Writer::default();
        w.flag(true).ue(0).ue(0).bits(3, 8).flag(true).bits(2, 2);
        w.ue(0).ue(0).bits(0xffff, 16);
        let nal = w.nal(1);
        let slice = SliceHeader::parse(header, &nal, &sps, &pps).unwrap();
        assert_eq!((slice.short_term, slice.short_term_bits), (set, 0));
    }

    #[test]
    fn only_lowest_layer_reference_pictures_anchor_the_order_count() {
        let nal = |kind, temporal_id| NalHeader {
            kind,
            layer: 0,
            temporal_id,
        };
        assert!(nal(1, 0).anchors_order_count());
        assert!(nal(hevc::NAL_CRA_NUT, 0).anchors_order_count());
        assert!(!nal(1, 1).anchors_order_count());
        assert!(!nal(0, 0).anchors_order_count());
        for leading in 6..=9 {
            assert!(!nal(leading, 0).anchors_order_count());
        }
        // Reserved picture types are no slices to decode.
        assert!(!nal(10, 0).is_slice() && !nal(22, 0).is_slice() && nal(9, 0).is_slice());
    }

    /// A small generator for damaged input: the same bytes on every run.
    pub(in crate::decode) struct Noise(pub u64);

    impl Noise {
        pub(in crate::decode) fn next(&mut self) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as usize
        }
    }

    #[test]
    fn damaged_headers_never_panic() {
        let spec = SpsSpec {
            sets: vec![
                ShortTermSet {
                    before: vec![(-1, true), (-2, true)],
                    after: vec![(1, true)],
                };
                3
            ],
            long_term: Some(vec![(5, true)]),
            default_scaling: true,
            ..SpsSpec::default()
        };
        let sps_nal = spec.nal();
        let sps = Sps::parse(&sps_nal).unwrap();
        let pps = Pps::parse(&pps_nal(None)).unwrap();
        let mut w = Writer::default();
        w.flag(true).ue(0).ue(1).bits(77, 8).flag(false).flag(true);
        w.ue(0).flag(true).ue(0).bits(0xffff, 16).bits(0x5555, 16);
        let sources = [sps_nal, pps_nal(Some((2, 2, &[3], &[4]))), w.nal(1)];
        let mut noise = Noise(0x9e37_79b9_7f4a_7c15);
        for source in &sources {
            for len in 0..source.len() {
                read_all(&source[..len], &sps, &pps);
            }
            for _ in 0..20_000 {
                let mut nal = source.clone();
                for _ in 0..=noise.next() % 4 {
                    let at = 2 + noise.next() % (nal.len() - 2);
                    nal[at] = noise.next() as u8;
                }
                read_all(&nal, &sps, &pps);
            }
        }
    }

    fn read_all(nal: &[u8], sps: &Sps, pps: &Pps) {
        if let Some(sps) = Sps::parse(nal) {
            assert!(sps.short_term_sets.len() <= 64);
            assert!(sps.crop.0 + sps.crop.2 <= sps.width);
            assert!(sps.crop.1 + sps.crop.3 <= sps.height);
            pps.fits(&sps);
        }
        if let Some(pps) = Pps::parse(nal) {
            pps.fits(sps);
        }
        if let Some(header) = NalHeader::read(nal) {
            slice_pps_id(header, nal);
            if let Some(slice) = SliceHeader::parse(header, nal, sps, pps) {
                assert!(slice.short_term.len() <= MAX_SET);
                assert!(slice.long_term.len() <= 64);
            }
        }
    }
}
