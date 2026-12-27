//! The work on pixels with SSE2, which every x86-64 processor has. `plain` has the same functions without it.
#![allow(unsafe_code)]

use super::vp8::{AREA, Decoder, Edges, Limits};
use std::arch::x86_64::*;

/// [`Decoder::picture`], with everything in it compiled for SSE2.
pub(super) fn picture(decoder: Decoder, alpha: Option<&[u8]>) -> Option<Vec<u8>> {
    // SAFETY: every x86-64 processor has SSE2, and that is all it asks for.
    unsafe { decoder.picture(alpha) }
}

#[inline]
#[target_feature(enable = "sse2")]
fn load(bytes: &[u8], at: usize) -> __m128i {
    let bytes: &[u8; 16] = bytes[at..at + 16].try_into().unwrap();
    // SAFETY: the reference is good for reading 16 bytes, and this load needs no alignment.
    unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) }
}

#[inline]
#[target_feature(enable = "sse2")]
fn store(bytes: &mut [u8], at: usize, value: __m128i) {
    let bytes: &mut [u8; 16] = (&mut bytes[at..at + 16]).try_into().unwrap();
    // SAFETY: the reference is good for writing 16 bytes, and this store needs no alignment.
    unsafe { _mm_storeu_si128(bytes.as_mut_ptr().cast(), value) }
}

#[inline]
#[target_feature(enable = "sse2")]
fn load8(bytes: &[u8], at: usize) -> __m128i {
    _mm_cvtsi64_si128(i64::from_le_bytes(bytes[at..at + 8].try_into().unwrap()))
}

#[inline]
#[target_feature(enable = "sse2")]
fn store8(bytes: &mut [u8], at: usize, value: __m128i) {
    bytes[at..at + 8].copy_from_slice(&_mm_cvtsi128_si64(value).to_le_bytes());
}

#[inline]
#[target_feature(enable = "sse2")]
fn load4(bytes: &[u8], at: usize) -> __m128i {
    _mm_cvtsi32_si128(i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()))
}

#[inline]
#[target_feature(enable = "sse2")]
fn store4(bytes: &mut [u8], at: usize, value: __m128i) {
    bytes[at..at + 4].copy_from_slice(&_mm_cvtsi128_si32(value).to_le_bytes());
}

#[inline]
#[target_feature(enable = "sse2")]
fn splat(value: u8) -> __m128i {
    _mm_set1_epi8(value as i8)
}

/// The two rows in each half of a 4x4 block.
#[inline]
#[target_feature(enable = "sse2")]
fn values(block: &[i16; 16]) -> [__m128i; 2] {
    let (halves, _) = block.as_chunks::<8>();
    // SAFETY: each reference is good for reading 16 bytes, and this load needs no alignment.
    unsafe { [_mm_loadu_si128((&raw const halves[0]).cast()), _mm_loadu_si128((&raw const halves[1]).cast())] }
}

/// Swaps rows and columns of two 4x4 blocks, one in the lower and one in the upper halves.
#[inline]
#[target_feature(enable = "sse2")]
fn swap_sides([a, b, c, d]: [__m128i; 4]) -> [__m128i; 4] {
    let (ab, cd) = (_mm_unpacklo_epi16(a, b), _mm_unpacklo_epi16(c, d));
    let (ab2, cd2) = (_mm_unpackhi_epi16(a, b), _mm_unpackhi_epi16(c, d));
    let (left, right) = (_mm_unpacklo_epi32(ab, cd), _mm_unpackhi_epi32(ab, cd));
    let (left2, right2) = (_mm_unpacklo_epi32(ab2, cd2), _mm_unpackhi_epi32(ab2, cd2));
    [
        _mm_unpacklo_epi64(left, left2),
        _mm_unpackhi_epi64(left, left2),
        _mm_unpacklo_epi64(right, right2),
        _mm_unpackhi_epi64(right, right2),
    ]
}

#[inline]
#[target_feature(enable = "sse2")]
fn turn([a, b, c, d]: [__m128i; 4]) -> [__m128i; 4] {
    // 35468 does not fit a signed factor: it counts as 35468 - 65536, and the value itself is added.
    let (big, small) = (_mm_set1_epi16(35468u16 as i16), _mm_set1_epi16(20091));
    let (even, odd) = (_mm_add_epi16(a, c), _mm_sub_epi16(a, c));
    let low = _mm_sub_epi16(_mm_mulhi_epi16(b, big), _mm_mulhi_epi16(d, small));
    let low = _mm_add_epi16(_mm_sub_epi16(b, d), low);
    let high = _mm_add_epi16(_mm_mulhi_epi16(b, small), _mm_mulhi_epi16(d, big));
    let high = _mm_add_epi16(_mm_add_epi16(b, d), high);
    [
        _mm_add_epi16(even, high),
        _mm_add_epi16(odd, low),
        _mm_sub_epi16(odd, low),
        _mm_sub_epi16(even, high),
    ]
}

/// What two blocks change, row by row (RFC 6386, section 14.3). The caller sees to it that 16 bits are enough.
#[inline]
#[target_feature(enable = "sse2")]
fn transform(rows: [__m128i; 4]) -> [__m128i; 4] {
    let [a, b, c, d] = swap_sides(turn(rows));
    let [a, b, c, d] = turn([_mm_add_epi16(a, _mm_set1_epi16(4)), b, c, d]);
    swap_sides([
        _mm_srai_epi16::<3>(a),
        _mm_srai_epi16::<3>(b),
        _mm_srai_epi16::<3>(c),
        _mm_srai_epi16::<3>(d),
    ])
}

#[inline]
#[target_feature(enable = "sse2")]
fn changed(pixels: __m128i, change: __m128i) -> __m128i {
    let sum = _mm_add_epi16(_mm_unpacklo_epi8(pixels, _mm_setzero_si128()), change);
    _mm_packus_epi16(sum, sum)
}

/// Adds the pixels of a transformed block.
#[inline]
#[target_feature(enable = "sse2")]
pub(super) fn add_block(area: &mut [u8], at: usize, block: &[i16; 16]) {
    let [upper, lower] = values(block);
    let zero = _mm_setzero_si128();
    let rows = transform([upper, _mm_unpackhi_epi64(upper, zero), lower, _mm_unpackhi_epi64(lower, zero)]);
    let area = &mut area[at..at + 3 * AREA + 4];
    for (y, row) in rows.into_iter().enumerate() {
        let pixels = load4(area, y * AREA);
        store4(area, y * AREA, changed(pixels, row));
    }
}

/// [`add_block`] for two blocks side by side.
#[inline]
#[target_feature(enable = "sse2")]
pub(super) fn add_blocks(area: &mut [u8], at: usize, blocks: &[[i16; 16]; 2]) {
    let ([upper, lower], [upper2, lower2]) = (values(&blocks[0]), values(&blocks[1]));
    let rows = transform([
        _mm_unpacklo_epi64(upper, upper2),
        _mm_unpackhi_epi64(upper, upper2),
        _mm_unpacklo_epi64(lower, lower2),
        _mm_unpackhi_epi64(lower, lower2),
    ]);
    let area = &mut area[at..at + 3 * AREA + 8];
    for (y, row) in rows.into_iter().enumerate() {
        let pixels = load8(area, y * AREA);
        store8(area, y * AREA, changed(pixels, row));
    }
}

/// [`add_block`] for a block of which only the first value is not 0.
#[inline]
#[target_feature(enable = "sse2")]
pub(super) fn add_flat(area: &mut [u8], at: usize, value: i16) {
    let change = _mm_set1_epi16(((i32::from(value) + 4) >> 3) as i16);
    let area = &mut area[at..at + 3 * AREA + 4];
    for y in 0..4 {
        let pixels = load4(area, y * AREA);
        store4(area, y * AREA, changed(pixels, change));
    }
}

/// Fills `SIDE` rows with the row above, each shifted by how much the pixel to its left differs from the corner.
#[inline]
#[target_feature(enable = "sse2")]
pub(super) fn true_motion<const SIDE: usize>(area: &mut [u8], at: usize) {
    let zero = _mm_setzero_si128();
    let above = load(area, at - AREA);
    let (left, right) = (_mm_unpacklo_epi8(above, zero), _mm_unpackhi_epi8(above, zero));
    let corner = i16::from(area[at - AREA - 1]);
    let rows = &mut area[at - 1..at + (SIDE - 1) * AREA + SIDE];
    for y in 0..SIDE {
        let step = _mm_set1_epi16(i16::from(rows[y * AREA]) - corner);
        let row = _mm_packus_epi16(_mm_add_epi16(left, step), _mm_add_epi16(right, step));
        if SIDE == 16 {
            store(rows, y * AREA + 1, row);
        } else {
            store8(rows, y * AREA + 1, row);
        }
    }
}

#[inline]
#[target_feature(enable = "sse2")]
fn apart(a: __m128i, b: __m128i) -> __m128i {
    _mm_or_si128(_mm_subs_epu8(a, b), _mm_subs_epu8(b, a))
}

/// All bits of a byte where `value` is not above `limit`.
#[inline]
#[target_feature(enable = "sse2")]
fn within(value: __m128i, limit: u8) -> __m128i {
    _mm_cmpeq_epi8(_mm_subs_epu8(value, splat(limit)), _mm_setzero_si128())
}

#[inline]
#[target_feature(enable = "sse2")]
fn small_step([p1, p0, q0, q1]: [__m128i; 4], limit: u8) -> __m128i {
    let (near, far) = (apart(p0, q0), apart(p1, q1));
    let half = _mm_srli_epi16::<1>(_mm_and_si128(far, splat(0xfe)));
    within(_mm_adds_epu8(_mm_adds_epu8(near, near), half), limit)
}

/// Signed bytes divided by 8, down.
#[inline]
#[target_feature(enable = "sse2")]
fn eighth(value: __m128i) -> __m128i {
    let zero = _mm_setzero_si128();
    let low = _mm_srai_epi16::<11>(_mm_unpacklo_epi8(zero, value));
    let high = _mm_srai_epi16::<11>(_mm_unpackhi_epi8(zero, value));
    _mm_packs_epi16(low, high)
}

/// How far the pixels beside the edge have to move, from signed pixels. `wide` lets the ones behind them count.
#[inline]
#[target_feature(enable = "sse2")]
fn step(wide: __m128i, [p1, p0, q0, q1]: [__m128i; 4]) -> __m128i {
    let outer = _mm_and_si128(_mm_subs_epi8(p1, q1), wide);
    let once = _mm_subs_epi8(q0, p0);
    _mm_adds_epi8(_mm_adds_epi8(_mm_adds_epi8(outer, once), once), once)
}

/// Moves them, and gives what the right ones lost.
#[inline]
#[target_feature(enable = "sse2")]
fn adjust(p0: &mut __m128i, q0: &mut __m128i, step: __m128i) -> __m128i {
    let right = eighth(_mm_adds_epi8(step, splat(4)));
    *p0 = _mm_adds_epi8(*p0, eighth(_mm_adds_epi8(step, splat(3))));
    *q0 = _mm_subs_epi8(*q0, right);
    right
}

/// Sixteen places along an edge (RFC 6386, section 15.3), from the fourth line before it to the fourth behind it.
#[inline]
#[target_feature(enable = "sse2")]
fn normal(lines: &mut [__m128i; 8], strong: bool, limits: &Limits) {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = *lines;
    let beside = _mm_max_epu8(apart(p1, p0), apart(q1, q0));
    let behind = _mm_max_epu8(
        _mm_max_epu8(apart(p3, p2), apart(p2, p1)),
        _mm_max_epu8(apart(q3, q2), apart(q2, q1)),
    );
    let edge = if strong { limits.outer } else { limits.inner };
    let mask = small_step([p1, p0, q0, q1], edge);
    let mask = _mm_and_si128(mask, within(_mm_max_epu8(beside, behind), limits.interior));
    let smooth = within(beside, limits.rough);
    let (all, sign) = (splat(255), splat(128));
    let [mut p2, mut p1, mut p0, mut q0, mut q1, mut q2] =
        [p2, p1, p0, q0, q1, q2].map(|line| _mm_xor_si128(line, sign));
    if strong {
        let step = _mm_and_si128(step(all, [p1, p0, q0, q1]), mask);
        adjust(&mut p0, &mut q0, _mm_andnot_si128(smooth, step));
        let step = _mm_and_si128(step, smooth);
        // The values are in the upper bytes, so are the 9s: the upper half of the product is 9 times the value.
        let (zero, nine) = (_mm_setzero_si128(), _mm_set1_epi16(9 << 8));
        let low = _mm_mulhi_epi16(_mm_unpacklo_epi8(zero, step), nine);
        let high = _mm_mulhi_epi16(_mm_unpackhi_epi8(zero, step), nine);
        let half = _mm_set1_epi16(63);
        let (mut low_sum, mut high_sum) = (half, half);
        for (p, q) in [(&mut p2, &mut q2), (&mut p1, &mut q1), (&mut p0, &mut q0)] {
            low_sum = _mm_add_epi16(low_sum, low);
            high_sum = _mm_add_epi16(high_sum, high);
            let change = _mm_packs_epi16(_mm_srai_epi16::<7>(low_sum), _mm_srai_epi16::<7>(high_sum));
            *p = _mm_adds_epi8(*p, change);
            *q = _mm_subs_epi8(*q, change);
        }
        lines[1] = _mm_xor_si128(p2, sign);
        lines[6] = _mm_xor_si128(q2, sign);
    } else {
        let step = _mm_and_si128(step(_mm_xor_si128(smooth, all), [p1, p0, q0, q1]), mask);
        let right = adjust(&mut p0, &mut q0, step);
        // (right + 1) / 2, down: the mean of unsigned bytes rounds up. Both sides are moved by 128 for it.
        let half = _mm_avg_epu8(_mm_xor_si128(right, sign), _mm_setzero_si128());
        let half = _mm_and_si128(_mm_sub_epi8(half, splat(64)), smooth);
        q1 = _mm_subs_epi8(q1, half);
        p1 = _mm_adds_epi8(p1, half);
    }
    lines[2] = _mm_xor_si128(p1, sign);
    lines[3] = _mm_xor_si128(p0, sign);
    lines[4] = _mm_xor_si128(q0, sign);
    lines[5] = _mm_xor_si128(q1, sign);
}

/// The filter of section 15.2.
#[inline]
#[target_feature(enable = "sse2")]
fn simple(lines: &mut [__m128i; 8], strong: bool, limits: &Limits) {
    let [_, _, p1, p0, q0, q1, _, _] = *lines;
    let mask = small_step([p1, p0, q0, q1], if strong { limits.outer } else { limits.inner });
    let (all, sign) = (splat(255), splat(128));
    let [p1, mut p0, mut q0, q1] = [p1, p0, q0, q1].map(|line| _mm_xor_si128(line, sign));
    let step = _mm_and_si128(step(all, [p1, p0, q0, q1]), mask);
    adjust(&mut p0, &mut q0, step);
    lines[3] = _mm_xor_si128(p0, sign);
    lines[4] = _mm_xor_si128(q0, sign);
}

/// Smooths the edge in the middle of the eight lines from `first` on.
#[inline]
#[target_feature(enable = "sse2")]
fn smooth<const SIMPLE: bool>(lines: &mut [__m128i], first: usize, strong: bool, limits: &Limits) {
    let lines: &mut [__m128i; 8] = (&mut lines[first..first + 8]).try_into().unwrap();
    if SIMPLE { simple(lines, strong, limits) } else { normal(lines, strong, limits) }
}

/// Puts the bytes of the second half of the lines between those of the first. Done four times to the 16 rows of a
/// picture part, whatever their length, it gives the columns.
#[inline]
#[target_feature(enable = "sse2")]
fn shuffle<const N: usize>(lines: [__m128i; N]) -> [__m128i; N] {
    let mut out = lines;
    let (first, second) = lines.split_at(N / 2);
    for ((out, first), second) in out.as_chunks_mut::<2>().0.iter_mut().zip(first).zip(second) {
        *out = [_mm_unpacklo_epi8(*first, *second), _mm_unpackhi_epi8(*first, *second)];
    }
    out
}

/// Eight columns of 16 rows. The rows come as `[row 0, row 8], [row 1, row 9]` and so on, eight pixels of each.
#[inline]
#[target_feature(enable = "sse2")]
fn eight_columns(rows: [__m128i; 8]) -> [__m128i; 8] {
    shuffle(shuffle(shuffle(rows)))
}

/// The edges between columns, 16 rows of luma.
#[inline]
#[target_feature(enable = "sse2")]
fn columns<const SIMPLE: bool>(plane: &mut [u8], at: usize, stride: usize, edges: Edges, limits: &Limits) {
    let zero = _mm_setzero_si128();
    if !edges.inner {
        if !edges.left {
            return;
        }
        let rows = &mut plane[at - 4..at + 15 * stride + 4];
        let mut lines = [zero; 8];
        for (y, line) in lines.iter_mut().enumerate() {
            *line = _mm_unpacklo_epi8(load8(rows, y * stride), load8(rows, (y + 8) * stride));
        }
        let mut lines = eight_columns(lines);
        smooth::<SIMPLE>(&mut lines, 0, true, limits);
        // Three times more and the bytes are back where they were, two rows in each line.
        for (y, line) in shuffle(shuffle(shuffle(lines))).into_iter().enumerate() {
            store8(rows, 2 * y * stride, line);
            store8(rows, (2 * y + 1) * stride, _mm_unpackhi_epi64(line, line));
        }
        return;
    }
    // Four columns before the square, then its own sixteen.
    let mut lines = [zero; 20];
    let mut own = [zero; 16];
    let rows = &plane[at..at + 15 * stride + 16];
    for (y, line) in own.iter_mut().enumerate() {
        *line = load(rows, y * stride);
    }
    lines[4..].copy_from_slice(&shuffle(shuffle(shuffle(shuffle(own)))));
    if edges.left {
        let rows = &mut plane[at - 4..at + 15 * stride];
        let mut before = [zero; 4];
        for (y, line) in before.iter_mut().enumerate() {
            let [a, b, c, d] = [0, 1, 2, 3].map(|row| load4(rows, (4 * y + row) * stride));
            *line = _mm_unpacklo_epi64(_mm_unpacklo_epi32(a, b), _mm_unpacklo_epi32(c, d));
        }
        lines[..4].copy_from_slice(&shuffle(shuffle(shuffle(shuffle(before)))));
        smooth::<SIMPLE>(&mut lines, 0, true, limits);
        before.copy_from_slice(&lines[..4]);
        for (y, line) in shuffle(shuffle(before)).into_iter().enumerate() {
            store4(rows, 4 * y * stride, line);
            store4(rows, (4 * y + 1) * stride, _mm_srli_si128::<4>(line));
            store4(rows, (4 * y + 2) * stride, _mm_srli_si128::<8>(line));
            store4(rows, (4 * y + 3) * stride, _mm_srli_si128::<12>(line));
        }
    }
    for first in [4, 8, 12] {
        smooth::<SIMPLE>(&mut lines, first, false, limits);
    }
    own.copy_from_slice(&lines[4..]);
    let rows = &mut plane[at..at + 15 * stride + 16];
    for (y, line) in shuffle(shuffle(shuffle(shuffle(own)))).into_iter().enumerate() {
        store(rows, y * stride, line);
    }
}

/// The edges between rows, 16 columns of luma.
#[inline]
#[target_feature(enable = "sse2")]
fn rows<const SIMPLE: bool>(plane: &mut [u8], at: usize, stride: usize, edges: Edges, limits: &Limits) {
    let first = if edges.top { 0 } else { 4 };
    let end = if edges.inner { 16 } else { 4 };
    if first >= end {
        return;
    }
    // From four rows before the first edge to four behind the last one.
    let rows = &mut plane[at + first * stride - 4 * stride..at + (end - 1) * stride + 16];
    let mut lines = [_mm_setzero_si128(); 8];
    for (y, line) in lines[4..].iter_mut().enumerate() {
        *line = load(rows, y * stride);
    }
    for edge in 0..(end - first) / 4 {
        lines.copy_within(4.., 0);
        let start = edge * 4 * stride;
        for (y, line) in lines[4..].iter_mut().enumerate() {
            *line = load(rows, start + (4 + y) * stride);
        }
        smooth::<SIMPLE>(&mut lines, 0, edges.top && edge == 0, limits);
        for (y, line) in lines.iter().enumerate().take(7).skip(1) {
            store(rows, start + y * stride, *line);
        }
    }
}

#[target_feature(enable = "sse2")]
pub(super) fn filter_luma(plane: &mut [u8], at: usize, stride: usize, edges: Edges, limits: &Limits) {
    columns::<false>(plane, at, stride, edges, limits);
    rows::<false>(plane, at, stride, edges, limits);
}

#[target_feature(enable = "sse2")]
pub(super) fn filter_simple(plane: &mut [u8], at: usize, stride: usize, edges: Edges, limits: &Limits) {
    columns::<true>(plane, at, stride, edges, limits);
    rows::<true>(plane, at, stride, edges, limits);
}

/// Both chroma planes at once: eight places along the edge of each.
#[target_feature(enable = "sse2")]
pub(super) fn filter_chroma(planes: [&mut [u8]; 2], at: usize, stride: usize, edges: Edges, limits: &Limits) {
    let [u, v] = planes;
    let mut lines = [_mm_setzero_si128(); 8];
    for (wanted, start, strong) in [(edges.left, at - 4, true), (edges.inner, at, false)] {
        if !wanted {
            continue;
        }
        let end = start + 7 * stride + 8;
        let (u, v) = (&mut u[start..end], &mut v[start..end]);
        for (y, line) in lines.iter_mut().enumerate() {
            *line = _mm_unpacklo_epi8(load8(u, y * stride), load8(v, y * stride));
        }
        lines = eight_columns(lines);
        normal(&mut lines, strong, limits);
        let swapped = shuffle(shuffle(shuffle(lines)));
        let (first, second) = swapped.split_at(4);
        for (plane, lines) in [(u, first), (v, second)] {
            for (y, line) in lines.iter().enumerate() {
                store8(plane, 2 * y * stride, *line);
                store8(plane, (2 * y + 1) * stride, _mm_unpackhi_epi64(*line, *line));
            }
        }
    }
    for (wanted, start, strong) in [(edges.top, at - 4 * stride, true), (edges.inner, at, false)] {
        if !wanted {
            continue;
        }
        let end = start + 7 * stride + 8;
        let (u, v) = (&mut u[start..end], &mut v[start..end]);
        for (y, line) in lines.iter_mut().enumerate() {
            *line = _mm_unpacklo_epi64(load8(u, y * stride), load8(v, y * stride));
        }
        normal(&mut lines, strong, limits);
        for (y, line) in lines.iter().enumerate().take(7).skip(1) {
            store8(u, y * stride, *line);
            store8(v, y * stride, _mm_unpackhi_epi64(*line, *line));
        }
    }
}

/// The chroma of sixteen pixels: each mixed from the four values around it, 9 to 3 to 3 to 1.
#[inline]
#[target_feature(enable = "sse2")]
fn mix(near: &[u8; 10], far: &[u8; 10]) -> __m128i {
    let zero = _mm_setzero_si128();
    // Three times the nearer row and once the farther one.
    let sums = |at: usize| {
        let near = _mm_unpacklo_epi8(load8(near, at), zero);
        let far = _mm_unpacklo_epi8(load8(far, at), zero);
        _mm_add_epi16(_mm_add_epi16(near, near), _mm_add_epi16(near, far))
    };
    let main = sums(1);
    let main = _mm_add_epi16(_mm_add_epi16(main, main), _mm_add_epi16(main, _mm_set1_epi16(8)));
    let left = _mm_srli_epi16::<4>(_mm_add_epi16(main, sums(0)));
    let right = _mm_srli_epi16::<4>(_mm_add_epi16(main, sums(2)));
    _mm_or_si128(left, _mm_slli_epi16::<8>(right))
}

#[inline]
#[target_feature(enable = "sse2")]
fn part(value: __m128i, factor: u16) -> __m128i {
    _mm_mulhi_epu16(value, _mm_set1_epi16(factor as i16))
}

/// Red, green and blue of eight pixels. Every value given is in the upper byte of its 16 bits.
#[inline]
#[target_feature(enable = "sse2")]
fn colours(luma: __m128i, u: __m128i, v: __m128i) -> [__m128i; 3] {
    let grey = part(luma, 19077);
    let red = _mm_add_epi16(_mm_sub_epi16(grey, _mm_set1_epi16(14234)), part(v, 26149));
    let less = _mm_add_epi16(part(u, 6419), part(v, 13320));
    let green = _mm_sub_epi16(_mm_add_epi16(grey, _mm_set1_epi16(8708)), less);
    // This one can go above 32767, but not above 65535.
    let blue = _mm_subs_epu16(_mm_adds_epu16(part(u, 33050), grey), _mm_set1_epi16(17685));
    [_mm_srai_epi16::<6>(red), _mm_srai_epi16::<6>(green), _mm_srli_epi16::<6>(blue)]
}

/// Sixteen pixels of one row. `chroma` has the nearer and the farther row of both planes, each from one value before
/// the first pixel's.
#[inline]
#[target_feature(enable = "sse2")]
pub(super) fn colour(luma: &[u8; 16], chroma: [&[u8; 10]; 4], alpha: &[u8; 16], out: &mut [u8; 64]) {
    let [u, u_far, v, v_far] = chroma;
    let zero = _mm_setzero_si128();
    let all = [load(luma, 0), mix(u, u_far), mix(v, v_far)];
    let [luma, u, v] = all.map(|line| _mm_unpacklo_epi8(zero, line));
    let [red, green, blue] = colours(luma, u, v);
    let [luma, u, v] = all.map(|line| _mm_unpackhi_epi8(zero, line));
    let [red2, green2, blue2] = colours(luma, u, v);
    let (red, green) = (_mm_packus_epi16(red, red2), _mm_packus_epi16(green, green2));
    let (blue, alpha) = (_mm_packus_epi16(blue, blue2), load(alpha, 0));
    let (rg, ba) = (_mm_unpacklo_epi8(red, green), _mm_unpacklo_epi8(blue, alpha));
    let (rg2, ba2) = (_mm_unpackhi_epi8(red, green), _mm_unpackhi_epi8(blue, alpha));
    store(out, 0, _mm_unpacklo_epi16(rg, ba));
    store(out, 16, _mm_unpackhi_epi16(rg, ba));
    store(out, 32, _mm_unpacklo_epi16(rg2, ba2));
    store(out, 48, _mm_unpackhi_epi16(rg2, ba2));
}

#[cfg(test)]
mod tests {
    use super::super::plain;
    use super::super::tests::Random;
    use super::*;

    /// Runs both versions of `$work` on copies of the same bytes and compares what they leave.
    macro_rules! same {
        ($bytes:expr, |$copy:ident, $version:ident| $work:expr) => {{
            let (mut one, mut two) = ($bytes, $bytes);
            {
                use super as $version;
                let $copy = &mut one;
                $work;
            }
            {
                use plain as $version;
                let $copy = &mut two;
                $work;
            }
            assert!(one == two);
        }};
    }

    #[target_feature(enable = "sse2")]
    fn compare(random: &mut Random) {
        const STRIDE: usize = 40;
        let mut area = [0; AREA * 17];
        random.pixels(&mut area);
        let mut blocks = [[0; 16]; 2];
        let most = [3, 60, 1000][random.below(3)];
        for value in blocks.as_flattened_mut() {
            *value = random.below(2 * most + 1) as i16 - most as i16;
        }
        // As large as the caller lets them get, at one place.
        blocks[1][random.below(16)] = [-3000, 3000][random.below(2)];
        let value = (random.below(38_001) as i32 - 19_000) as i16;
        same!(area, |area, version| version::add_block(area, 36, &blocks[0]));
        same!(area, |area, version| version::add_blocks(area, 36, &blocks));
        same!(area, |area, version| version::add_flat(area, 36, value));
        same!(area, |area, version| version::true_motion::<16>(area, 36));
        same!(area, |area, version| version::true_motion::<8>(area, 36));

        let mut planes = [[0; STRIDE * 24]; 2];
        for plane in &mut planes {
            random.pixels(plane);
        }
        let mut limit = |most| random.below(most) as u8;
        let limits = Limits { outer: limit(194), inner: limit(190), interior: limit(64), rough: limit(3) };
        let edges = Edges { left: limit(2) > 0, top: limit(2) > 0, inner: limit(2) > 0 };
        let at = 4 * STRIDE + 4;
        same!(planes, |planes, version| version::filter_luma(&mut planes[0], at, STRIDE, edges, &limits));
        same!(planes, |planes, version| version::filter_simple(&mut planes[0], at, STRIDE, edges, &limits));
        same!(planes, |planes, version| {
            let [u, v] = planes;
            version::filter_chroma([u, v], at, STRIDE, edges, &limits);
        });

        let mut lines = [[0; 16]; 6];
        lines.iter_mut().for_each(|line| random.pixels(line));
        let [luma, alpha, chroma @ ..] = &lines;
        let chroma = [0, 1, 2, 3].map(|index| chroma[index].first_chunk::<10>().unwrap());
        same!([0; 64], |out, version| version::colour(luma, chroma, alpha, out));
    }

    #[test]
    fn both_versions_give_the_same_pixels() {
        let mut random = Random(1);
        for _ in 0..20_000 {
            // SAFETY: every x86-64 processor has SSE2.
            unsafe { compare(&mut random) };
        }
    }
}
