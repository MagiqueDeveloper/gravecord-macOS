//! A VP8 key frame (RFC 6386): the header, the values of every macroblock, and the rows of the finished picture. Only
//! the rows that are still needed are kept beside the picture.

use super::bits::Bits;
use super::blocks;
#[cfg(not(target_arch = "x86_64"))]
use super::plain as pixels;
#[cfg(target_arch = "x86_64")]
use super::sse2 as pixels;
use super::tables::{AC_STEPS, BLOCK_MODES, DC_STEPS, TOKEN_UPDATES, TOKENS};

/// The bytes from one row of the small working areas to the next.
pub(super) const AREA: usize = 32;
/// Where a macroblock starts in the luma area: behind the row above it and the column to its left.
const LUMA: usize = AREA + 4;
/// The same for both planes in the chroma area.
const CHROMA: [usize; 2] = [AREA + 4, AREA + 20];

/// Rows kept from the macroblocks above: the next ones may still smooth them, or mix their chroma.
const KEPT_LUMA: usize = 8;
const KEPT_CHROMA: usize = 4;

const ZIGZAG: [u8; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const BANDS: [u8; 16] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7];

/// What a macroblock is guessed from. `BLOCKS`: every 4x4 block for itself.
const DC: u8 = 0;
const VERTICAL: u8 = 1;
const HORIZONTAL: u8 = 2;
const TRUE_MOTION: u8 = 3;
const BLOCKS: u8 = 4;

/// The probabilities of the token tree by place and context. The sizes let an index be cut to fit instead of checked.
type Tokens = [[[u8; 16]; 4]; 32];

/// How strongly an edge is smoothed.
#[derive(Clone, Copy, Default)]
pub(super) struct Limits {
    /// The largest step across the edge of a macroblock that is smoothed, and across an edge inside.
    pub outer: u8,
    pub inner: u8,
    /// The largest difference between neighbours on one side.
    pub interior: u8,
    /// From here on a difference beside the edge belongs to the picture.
    pub rough: u8,
}

/// The edges of a macroblock to smooth.
#[derive(Clone, Copy, Default)]
pub(super) struct Edges {
    pub left: bool,
    pub top: bool,
    pub inner: bool,
}

/// The factors of a segment's values: the first one of a block and the others.
#[derive(Clone, Copy, Default)]
struct Steps {
    luma: [i32; 2],
    luma_means: [i32; 2],
    chroma: [i32; 2],
}

/// Everything before the first macroblock.
pub(super) struct Header<'a> {
    pub width: usize,
    pub height: usize,
    modes: Bits<'a>,
    parts: Vec<Bits<'a>>,
    tokens: Box<[Tokens; 4]>,
    steps: [Steps; 4],
    /// The probabilities of the segment numbers, when macroblocks have one.
    segments: Option<[u8; 3]>,
    /// The probability that a macroblock has values, when macroblocks say so.
    filled: Option<u8>,
    simple_filter: bool,
    /// By segment, and whether the macroblock is guessed in blocks. `None`: not smoothed.
    limits: [[Option<Limits>; 2]; 4],
}

impl<'a> Header<'a> {
    pub fn read(data: &'a [u8]) -> Option<Self> {
        let [a, b, c, start @ .., w, w2, h, h2] = *data.first_chunk::<10>()?;
        if a & 1 != 0 || start != [0x9d, 0x01, 0x2a] {
            return None;
        }
        let width = usize::from(u16::from_le_bytes([w, w2]) & 0x3fff);
        let height = usize::from(u16::from_le_bytes([h, h2]) & 0x3fff);
        let first = (usize::from(a) | usize::from(b) << 8 | usize::from(c) << 16) >> 5;
        let (first, mut rest) = data[10..].split_at_checked(first)?;
        // The modes of a macroblock take more than three bits, whatever they are: so a short file that claims a huge
        // picture is refused before anything is made for it.
        let macroblocks = width.div_ceil(16) * height.div_ceil(16);
        if macroblocks == 0 || macroblocks * 3 > first.len() * 8 {
            return None;
        }
        let mut modes = Bits::new(first)?;
        if modes.flag() {
            return None;
        }
        // Whether values can leave 0 to 255. They are cut to that in any case.
        modes.flag();

        let segmented = modes.flag();
        let mut segments = None;
        let (mut added, mut levels, mut filters) = (false, [0; 4], [0; 4]);
        if segmented {
            let numbered = modes.flag();
            if modes.flag() {
                added = !modes.flag();
                levels = std::array::from_fn(|_| modes.signed(7));
                filters = std::array::from_fn(|_| modes.signed(6));
            }
            if numbered {
                segments = Some(std::array::from_fn(|_| if modes.flag() { modes.number(8) as u8 } else { 255 }));
            }
        }

        let simple_filter = modes.flag();
        let filter = modes.number(6);
        let sharpness = modes.number(3);
        let (mut key_frame, mut in_blocks) = (0, 0);
        if modes.flag() && modes.flag() {
            let by_frame: [i32; 4] = std::array::from_fn(|_| modes.signed(6));
            let by_mode: [i32; 4] = std::array::from_fn(|_| modes.signed(6));
            (key_frame, in_blocks) = (by_frame[0], by_mode[0]);
        }
        let limits = filters.map(|own| {
            let level = match (segmented, added) {
                (true, true) => filter + own,
                (true, false) => own,
                _ => filter,
            };
            [0, in_blocks].map(|more| {
                let level = (level.clamp(0, 63) + key_frame + more).clamp(0, 63);
                (filter > 0 && level > 0).then(|| {
                    let interior = match sharpness {
                        0 => level,
                        1..=4 => (level >> 1).min(9 - sharpness),
                        _ => (level >> 2).min(9 - sharpness),
                    };
                    let interior = interior.max(1);
                    Limits {
                        outer: ((level + 2) * 2 + interior) as u8,
                        inner: (level * 2 + interior) as u8,
                        interior: interior as u8,
                        rough: u8::from(level >= 15) + u8::from(level >= 40),
                    }
                })
            })
        });

        let count = 1 << modes.number(2);
        let (sizes, mut left) = rest.split_at_checked(3 * (count - 1))?;
        let mut parts = Vec::with_capacity(count);
        for size in sizes.as_chunks::<3>().0 {
            let [a, b, c] = size.map(usize::from);
            (rest, left) = left.split_at_checked(a | b << 8 | c << 16)?;
            parts.push(Bits::new(rest)?);
        }
        parts.push(Bits::new(left)?);

        let level = modes.number(7);
        let [luma, means, means_others, chroma, chroma_others] = std::array::from_fn(|_| modes.signed(4));
        let steps = levels.map(|own| {
            let base = match (segmented, added) {
                (true, true) => level + own,
                (true, false) => own,
                _ => level,
            };
            let first = |more: i32| i32::from(DC_STEPS[(base + more).clamp(0, 127) as usize]);
            let others = |more: i32| i32::from(AC_STEPS[(base + more).clamp(0, 127) as usize]);
            Steps {
                luma: [first(luma), others(0)],
                luma_means: [first(means) * 2, (others(means_others) * 155 / 100).max(8)],
                chroma: [first(chroma).min(132), others(chroma_others)],
            }
        });
        // Whether the probabilities stay for the next frame: there is none.
        modes.flag();

        let mut tokens = Box::new([[[[0; 16]; 4]; 32]; 4]);
        for ((tokens, plane), updates) in tokens.iter_mut().zip(&TOKENS).zip(&TOKEN_UPDATES) {
            let mut bands = *plane;
            let updates = updates.as_flattened().as_flattened();
            for (value, update) in bands.as_flattened_mut().as_flattened_mut().iter_mut().zip(updates) {
                if modes.read(*update) {
                    *value = modes.number(8) as u8;
                }
            }
            for (place, band) in tokens.iter_mut().zip(BANDS) {
                for (context, values) in place.iter_mut().zip(&bands[usize::from(band)]) {
                    context[..11].copy_from_slice(values);
                }
            }
        }
        let filled = modes.flag().then(|| modes.number(8) as u8);
        if modes.ran_out() {
            return None;
        }
        Some(Self { width, height, modes, parts, tokens, steps, segments, filled, simple_filter, limits })
    }
}

/// A plane of the picture, as many rows as are worked on at once.
struct Plane {
    rows: Vec<u8>,
    stride: usize,
}

impl Plane {
    fn row(&self, row: usize) -> &[u8] {
        &self.rows[row * self.stride..][..self.stride]
    }
}

/// What the macroblocks above and to the left leave for the next ones.
#[derive(Clone, Copy)]
struct Beside {
    modes: [u8; 4],
    /// Which blocks had values: the means, four of luma, two of each chroma plane.
    filled: [u8; 9],
}

const NOTHING_BESIDE: Beside = Beside { modes: [blocks::DC; 4], filled: [0; 9] };

pub(super) struct Decoder<'a> {
    header: Header<'a>,
    across: usize,
    /// By column: what is above, the lowest pixels there before they are smoothed, and what to smooth in this row.
    above: Vec<Beside>,
    above_luma: Vec<[u8; 16]>,
    above_chroma: Vec<[[u8; 8]; 2]>,
    smooth: Vec<Option<(Limits, bool)>>,
    luma: Plane,
    /// Both with a column more on each side, which repeats the outermost one.
    chroma: [Plane; 2],
}

/// One macroblock.
struct Macroblock {
    mode: u8,
    blocks: [u8; 16],
    chroma_mode: u8,
    values: [[i16; 16]; 24],
    /// By block: 0 without values, 1 with only the first one, 2 with more.
    kinds: [u8; 24],
}

/// A value of 5 or more, or 2 to 4 (RFC 6386, section 13.2).
#[inline]
fn large(bits: &mut Bits, tree: &[u8; 16]) -> i32 {
    if !bits.read(tree[3]) {
        if !bits.read(tree[4]) {
            return 2;
        }
        return 3 + i32::from(bits.read(tree[5]));
    }
    let (base, more): (i32, &[u8]) = if !bits.read(tree[6]) {
        if !bits.read(tree[7]) { (5, &[159]) } else { (7, &[165, 145]) }
    } else if !bits.read(tree[8]) {
        if !bits.read(tree[9]) { (11, &[173, 148, 140]) } else { (19, &[176, 155, 140, 135]) }
    } else if !bits.read(tree[10]) {
        (35, &[180, 157, 141, 134, 130])
    } else {
        (67, &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129])
    };
    base + more.iter().fold(0, |value, no| value << 1 | i32::from(bits.read(*no)))
}

/// Reads the values of a block from place `first` on and gives the place behind the last one. `top` collects the bits
/// of all sizes: it shows when they get large.
#[inline(never)]
fn read_block(
    from: &mut Bits,
    tokens: &Tokens,
    context: u8,
    first: usize,
    steps: [i32; 2],
    block: &mut [i16; 16],
    top: &mut i32,
) -> usize {
    // A copy of its own stays in registers.
    let mut bits = *from;
    let mut place = first;
    let mut tree = &tokens[place & 31][usize::from(context & 3)];
    'values: while bits.read(tree[0]) {
        while !bits.read(tree[1]) {
            place += 1;
            if place == 16 {
                break 'values;
            }
            tree = &tokens[place & 31][0];
        }
        let (value, context) = if bits.read(tree[2]) { (large(&mut bits, tree), 2) } else { (1, 1) };
        let value = value * steps[usize::from(place > 0)];
        *top |= value;
        block[usize::from(ZIGZAG[place & 15] & 15)] = bits.sign(value) as i16;
        place += 1;
        if place == 16 {
            break;
        }
        tree = &tokens[place & 31][context];
    }
    *from = bits;
    place
}

/// Turns the block of means into the first value of each luma block (RFC 6386, section 14.3).
fn spread(means: &[i16; 16]) -> [i32; 16] {
    let turn = |[a, b, c, d]: [i32; 4]| {
        let (outer, inner) = (a + d, b + c);
        let (outer2, inner2) = (a - d, b - c);
        [outer + inner, outer2 + inner2, outer - inner, outer2 - inner2]
    };
    let columns: [[i32; 4]; 4] =
        std::array::from_fn(|x| turn(std::array::from_fn(|y| i32::from(means[y * 4 + x]))));
    let mut out = [0; 16];
    for (y, row) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *row = turn(columns.map(|column| column[y])).map(|value| (value + 3) >> 3);
    }
    out
}

/// The sizes of a block's values together that 16 bits are enough for, in every step of the transform.
const MOST: u32 = 19_000;

impl<'a> Decoder<'a> {
    pub fn new(header: Header<'a>) -> Self {
        let across = header.width.div_ceil(16);
        let stride = across * 8 + 2;
        let chroma = || Plane { rows: vec![0; stride * (KEPT_CHROMA + 8)], stride };
        Self {
            across,
            above: vec![NOTHING_BESIDE; across],
            above_luma: vec![[127; 16]; across],
            above_chroma: vec![[[127; 8]; 2]; across],
            smooth: vec![None; across],
            luma: Plane { rows: vec![0; across * 16 * (KEPT_LUMA + 16)], stride: across * 16 },
            chroma: [chroma(), chroma()],
            header,
        }
    }

    /// The whole picture as RGBA, with the alpha of `alpha` or none missing.
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
    pub fn picture(mut self, alpha: Option<&[u8]>) -> Option<Vec<u8>> {
        let (width, height) = (self.header.width, self.header.height);
        let mut out = vec![0; width * height * 4];
        let mut left = &mut out[..];
        let mut done = 0;
        let mut one = Macroblock {
            mode: 0,
            blocks: [0; 16],
            chroma_mode: 0,
            values: [[0; 16]; 24],
            kinds: [0; 24],
        };
        let down = height.div_ceil(16);
        for row in 0..down {
            self.macroblocks(row, &mut one)?;
            self.smooth_row(row > 0);
            // The rows that the next macroblocks cannot change any more, and whose chroma is all there.
            let end = if row + 1 == down { height } else { row * 16 + 9 };
            let (now, later) = left.split_at_mut((end - done) * width * 4);
            for (out, y) in now.chunks_exact_mut(width * 4).zip(done..) {
                let alpha = alpha.map(|alpha| &alpha[y * width..][..width]);
                self.colour_row(y, row, out, alpha);
            }
            left = later;
            done = end;
            let kept = self.luma.stride * 16;
            self.luma.rows.copy_within(kept.., 0);
            for plane in &mut self.chroma {
                plane.rows.copy_within(plane.stride * 8.., 0);
            }
        }
        Some(out)
    }

    /// Reads and draws one row of macroblocks, not smoothed yet.
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
    fn macroblocks(&mut self, row: usize, one: &mut Macroblock) -> Option<()> {
        let part = row % self.header.parts.len();
        let mut beside = NOTHING_BESIDE;
        let mut luma = [129; AREA * 17];
        let mut chroma = [129; AREA * 9];
        if row == 0 {
            luma[..AREA].fill(127);
            chroma[..AREA].fill(127);
        }
        for column in 0..self.across {
            let header = &mut self.header;
            let modes = &mut header.modes;
            let segment = header.segments.map_or(0, |[first, low, high]| {
                if modes.read(first) { 2 + usize::from(modes.read(high)) } else { usize::from(modes.read(low)) }
            });
            let empty = header.filled.is_some_and(|filled| modes.read(filled));
            let above = &mut self.above[column];
            read_modes(modes, one, above, &mut beside);
            let filled = if empty {
                // The means belong to the next macroblock that has some.
                let keep = usize::from(one.mode == BLOCKS);
                above.filled[keep..].fill(0);
                beside.filled[keep..].fill(0);
                false
            } else {
                let bits = &mut header.parts[part];
                read_values(bits, &header.tokens, &header.steps[segment], one, above, &mut beside)?
            };
            let inner = one.mode == BLOCKS || filled;
            self.smooth[column] =
                header.limits[segment][usize::from(one.mode == BLOCKS)].map(|limits| (limits, inner));

            // The edges: above from the last row, to the left from the last macroblock.
            luma[4..20].copy_from_slice(&self.above_luma[column]);
            let beyond = match self.above_luma.get(column + 1) {
                Some(next) if row > 0 => *next.first_chunk::<4>()?,
                _ => [self.above_luma[column][15]; 4],
            };
            for row in [0, 4, 8, 12] {
                luma[row * AREA + 20..][..4].copy_from_slice(&beyond);
            }
            for (plane, start) in CHROMA.into_iter().enumerate() {
                chroma[start - AREA..][..8].copy_from_slice(&self.above_chroma[column][plane]);
            }
            draw_luma(one, &mut luma, [row > 0, column > 0]);
            draw_chroma(one, &mut chroma, [row > 0, column > 0]);

            let start = KEPT_LUMA * self.luma.stride + column * 16;
            for (out, row) in self.luma.rows[start..].chunks_mut(self.luma.stride).zip(luma[LUMA..].chunks(AREA)) {
                out[..16].copy_from_slice(&row[..16]);
            }
            self.above_luma[column].copy_from_slice(&luma[LUMA + 15 * AREA..][..16]);
            for ((plane, start), above) in self.chroma.iter_mut().zip(CHROMA).zip(&mut self.above_chroma[column]) {
                let to = KEPT_CHROMA * plane.stride + 1 + column * 8;
                for (out, row) in plane.rows[to..].chunks_mut(plane.stride).zip(chroma[start..].chunks(AREA)) {
                    out[..8].copy_from_slice(&row[..8]);
                }
                above.copy_from_slice(&chroma[start + 7 * AREA..][..8]);
            }
            // The last column is the one to the left of the next macroblock.
            for row in luma.as_chunks_mut::<AREA>().0 {
                row[3] = row[19];
            }
            for row in chroma.as_chunks_mut::<AREA>().0 {
                row[3] = row[11];
                row[19] = row[27];
            }
        }
        (!self.header.modes.ran_out() && !self.header.parts[part].ran_out()).then_some(())
    }

    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
    fn smooth_row(&mut self, top: bool) {
        let [u, v] = &mut self.chroma;
        for (column, smooth) in self.smooth.iter().enumerate() {
            let Some((limits, inner)) = smooth else {
                continue;
            };
            let edges = Edges { left: column > 0, top, inner: *inner };
            let at = KEPT_LUMA * self.luma.stride + column * 16;
            if self.header.simple_filter {
                pixels::filter_simple(&mut self.luma.rows, at, self.luma.stride, edges, limits);
            } else {
                pixels::filter_luma(&mut self.luma.rows, at, self.luma.stride, edges, limits);
                let at = KEPT_CHROMA * u.stride + 1 + column * 8;
                pixels::filter_chroma([&mut u.rows, &mut v.rows], at, u.stride, edges, limits);
            }
        }
    }

    /// Row `y` of the picture, while `row` is the last row of macroblocks.
    #[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
    fn colour_row(&mut self, y: usize, row: usize, out: &mut [u8], alpha: Option<&[u8]>) {
        let (width, height) = (self.header.width, self.header.height);
        let last = (height - 1) / 2;
        // An odd row is nearer to its own chroma than to the next one, an even one than to the one before.
        let near = y / 2;
        let far = if y % 2 == 1 { (near + 1).min(last) } else { near.saturating_sub(1) };
        let [near, far] = [near, far].map(|y| y + KEPT_CHROMA - row * 8);
        for plane in &mut self.chroma {
            for row in [near, far] {
                let row = &mut plane.rows[row * plane.stride..][..plane.stride];
                let end = width.div_ceil(2);
                row[0] = row[1];
                row[end + 1] = row[end];
            }
        }
        let luma = self.luma.row(y + KEPT_LUMA - row * 16).as_chunks::<16>().0;
        let [u, v] = &self.chroma;
        let lines = [u.row(near), u.row(far), v.row(near), v.row(far)];
        let [u, u_far, v, v_far] = lines.map(|line| line.array_windows::<10>().step_by(8));
        let chroma = u.zip(u_far).zip(v.zip(v_far)).map(|((u, u_far), (v, v_far))| [u, u_far, v, v_far]);
        let (out, out_end) = out.as_chunks_mut::<64>();
        let (alpha, alpha_end) = alpha.unwrap_or_default().as_chunks::<16>();
        let mut groups = luma.iter().zip(chroma);
        if alpha.is_empty() {
            for (out, (luma, chroma)) in out.iter_mut().zip(&mut groups) {
                pixels::colour(luma, chroma, &[255; 16], out);
            }
        } else {
            for ((out, alpha), (luma, chroma)) in out.iter_mut().zip(alpha).zip(&mut groups) {
                pixels::colour(luma, chroma, alpha, out);
            }
        }
        if let Some((luma, chroma)) = groups.next()
            && !out_end.is_empty()
        {
            let (mut whole, mut end) = ([0; 64], [255; 16]);
            end[..alpha_end.len()].copy_from_slice(alpha_end);
            pixels::colour(luma, chroma, &end, &mut whole);
            out_end.copy_from_slice(&whole[..out_end.len()]);
        }
    }
}

/// How a macroblock is guessed (RFC 6386, section 11.2 on).
fn read_modes(bits: &mut Bits, one: &mut Macroblock, above: &mut Beside, beside: &mut Beside) {
    one.mode = if !bits.read(145) {
        BLOCKS
    } else if !bits.read(156) {
        if bits.read(163) { VERTICAL } else { DC }
    } else if bits.read(128) {
        TRUE_MOTION
    } else {
        HORIZONTAL
    };
    if one.mode == BLOCKS {
        for (row, left) in one.blocks.as_chunks_mut::<4>().0.iter_mut().zip(&mut beside.modes) {
            for (block, above) in row.iter_mut().zip(&mut above.modes) {
                let mode = read_block_mode(bits, &BLOCK_MODES[usize::from(*above)][usize::from(*left)]);
                (*block, *above, *left) = (mode, mode, mode);
            }
        }
    } else {
        let mode = match one.mode {
            VERTICAL => blocks::VERTICAL,
            HORIZONTAL => blocks::HORIZONTAL,
            TRUE_MOTION => blocks::TRUE_MOTION,
            _ => blocks::DC,
        };
        above.modes = [mode; 4];
        beside.modes = [mode; 4];
    }
    one.chroma_mode = if !bits.read(142) {
        DC
    } else if !bits.read(114) {
        VERTICAL
    } else if bits.read(183) {
        TRUE_MOTION
    } else {
        HORIZONTAL
    };
}

fn read_block_mode(bits: &mut Bits, tree: &[u8; 9]) -> u8 {
    if !bits.read(tree[0]) {
        blocks::DC
    } else if !bits.read(tree[1]) {
        blocks::TRUE_MOTION
    } else if !bits.read(tree[2]) {
        blocks::VERTICAL
    } else if !bits.read(tree[3]) {
        if !bits.read(tree[4]) {
            blocks::HORIZONTAL
        } else if !bits.read(tree[5]) {
            blocks::RIGHT_DOWN
        } else {
            blocks::VERTICAL_RIGHT
        }
    } else if !bits.read(tree[6]) {
        blocks::LEFT_DOWN
    } else if !bits.read(tree[7]) {
        blocks::VERTICAL_LEFT
    } else if !bits.read(tree[8]) {
        blocks::HORIZONTAL_DOWN
    } else {
        blocks::HORIZONTAL_UP
    }
}

/// Reads the values of a macroblock and tells whether there were any. `None` when they are larger than any encoder
/// makes them.
fn read_values(
    bits: &mut Bits,
    tokens: &[Tokens; 4],
    steps: &Steps,
    one: &mut Macroblock,
    above: &mut Beside,
    beside: &mut Beside,
) -> Option<bool> {
    let mut any = false;
    let mut top = 0;
    let (mut first, mut plane) = (0, 3);
    if one.mode != BLOCKS {
        let mut means = [0; 16];
        let context = above.filled[0] + beside.filled[0];
        let end = read_block(bits, &tokens[1], context, 0, steps.luma_means, &mut means, &mut top);
        above.filled[0] = u8::from(end > 0);
        beside.filled[0] = u8::from(end > 0);
        if top > i32::from(i16::MAX) {
            return None;
        }
        top = 0;
        if end > 0 {
            for (block, value) in one.values.iter_mut().zip(spread(&means)) {
                block[0] = i16::try_from(value).ok()?;
                top |= value.abs();
            }
        }
        (first, plane) = (1, 0);
    }
    let squares = [(0, 4, 1, plane, steps.luma), (16, 2, 5, 2, steps.chroma), (20, 2, 7, 2, steps.chroma)];
    for (start, side, contexts, plane, steps) in squares {
        let first = if start == 0 { first } else { 0 };
        for y in 0..side {
            let mut left = beside.filled[contexts + y];
            for x in 0..side {
                let above = &mut above.filled[contexts + x];
                let index = start + y * side + x;
                let block = &mut one.values[index];
                let end = read_block(bits, &tokens[plane], *above + left, first, steps, block, &mut top);
                left = u8::from(end > first);
                *above = left;
                any |= end > first || block[0] != 0;
                one.kinds[index] = if end > 1 { 2 } else { u8::from(block[0] != 0) };
            }
            beside.filled[contexts + y] = left;
        }
    }
    if top >= 1024 {
        let sum = |block: &[i16; 16]| block.iter().map(|value| u32::from(value.unsigned_abs())).sum::<u32>();
        if top > i32::from(i16::MAX) || one.values.iter().any(|block| sum(block) > MOST) {
            return None;
        }
    }
    Some(any)
}

/// Adds the values of the blocks from `first` on, `side` in a row, and clears them.
#[inline]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn add(one: &mut Macroblock, first: usize, side: usize, area: &mut [u8], start: usize) {
    let kinds = one.kinds[first..first + side * side].as_chunks_mut::<2>().0;
    let values = one.values[first..first + side * side].as_chunks_mut::<2>().0;
    for (index, (kinds, values)) in kinds.iter_mut().zip(values).enumerate() {
        let index = index * 2;
        let at = start + index / side * 4 * AREA + index % side * 4;
        if kinds.contains(&2) {
            pixels::add_blocks(area, at, values);
            *values = [[0; 16]; 2];
        } else {
            for (x, (kind, block)) in kinds.iter().zip(values).enumerate() {
                if *kind == 1 {
                    pixels::add_flat(area, at + 4 * x, block[0]);
                    block[0] = 0;
                }
            }
        }
        *kinds = [0; 2];
    }
}

/// Fills a square with what is around it. `known`: whether there is something above, and to the left.
#[inline]
#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn guess<const SIDE: usize>(mode: u8, area: &mut [u8], at: usize, known: [bool; 2]) {
    let above: [u8; SIDE] = std::array::from_fn(|x| area[at - AREA + x]);
    let rows = |area: &mut [u8], row: &dyn Fn(u8) -> [u8; SIDE]| {
        for part in area[at - 1..].chunks_mut(AREA).take(SIDE) {
            let (left, part) = part.split_at_mut(1);
            part[..SIDE].copy_from_slice(&row(left[0]));
        }
    };
    match mode {
        VERTICAL => rows(area, &|_| above),
        HORIZONTAL => rows(area, &|left| [left; SIDE]),
        TRUE_MOTION => pixels::true_motion::<SIDE>(area, at),
        // DC
        _ => {
            let top: u32 = above.iter().map(|pixel| u32::from(*pixel)).sum();
            let left: u32 = (0..SIDE).map(|y| u32::from(area[at - 1 + y * AREA])).sum();
            let side = SIDE as u32;
            let mean = match known {
                [true, true] => (top + left + side) / (2 * side),
                [true, false] => (top + side / 2) / side,
                [false, true] => (left + side / 2) / side,
                [false, false] => 128,
            };
            rows(area, &|_| [mean as u8; SIDE]);
        }
    }
}

#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn draw_luma(one: &mut Macroblock, area: &mut [u8], known: [bool; 2]) {
    if one.mode != BLOCKS {
        guess::<16>(one.mode, area, LUMA, known);
        add(one, 0, 4, area, LUMA);
        return;
    }
    for (index, (values, kind)) in one.values.iter_mut().zip(&mut one.kinds).take(16).enumerate() {
        let at = LUMA + index / 4 * 4 * AREA + index % 4 * 4;
        let edge = &area[at - AREA - 1..at + 3 * AREA];
        let left = [edge[AREA], edge[2 * AREA], edge[3 * AREA], edge[4 * AREA]];
        let above = std::array::from_fn(|x| edge[1 + x]);
        let block = blocks::guess(one.blocks[index], edge[0], left, above);
        for (out, row) in area[at..].chunks_mut(AREA).zip(block) {
            out[..4].copy_from_slice(&row.to_le_bytes());
        }
        match *kind {
            0 => {}
            1 => pixels::add_flat(area, at, values[0]),
            _ => pixels::add_block(area, at, values),
        }
        *values = [0; 16];
        *kind = 0;
    }
}

#[cfg_attr(target_arch = "x86_64", target_feature(enable = "sse2"))]
fn draw_chroma(one: &mut Macroblock, area: &mut [u8], known: [bool; 2]) {
    for (first, at) in [16, 20].into_iter().zip(CHROMA) {
        guess::<8>(one.chroma_mode, area, at, known);
        add(one, first, 2, area, at);
    }
}
