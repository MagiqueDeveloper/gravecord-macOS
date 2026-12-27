//! The work on pixels without any processor's own instructions. `sse2` has the same functions.

use super::vp8::{AREA, Edges, Limits};

/// Adds the pixels of a transformed block (RFC 6386, section 14.3).
pub(super) fn add_block(area: &mut [u8], at: usize, block: &[i16; 16]) {
    fn turn([a, b, c, d]: [i32; 4]) -> [i32; 4] {
        let (even, odd) = (a + c, a - c);
        let low = ((b * 35468) >> 16) - (d + ((d * 20091) >> 16));
        let high = b + ((b * 20091) >> 16) + ((d * 35468) >> 16);
        [even + high, odd + low, odd - low, even - high]
    }
    let columns: [[i32; 4]; 4] =
        std::array::from_fn(|x| turn(std::array::from_fn(|y| i32::from(block[y * 4 + x]))));
    for y in 0..4 {
        let mut row = columns.map(|column| column[y]);
        row[0] += 4;
        for (pixel, change) in area[at + y * AREA..][..4].iter_mut().zip(turn(row)) {
            *pixel = (i32::from(*pixel) + (change >> 3)).clamp(0, 255) as u8;
        }
    }
}

/// [`add_block`] for two blocks side by side.
pub(super) fn add_blocks(area: &mut [u8], at: usize, blocks: &[[i16; 16]; 2]) {
    add_block(area, at, &blocks[0]);
    add_block(area, at + 4, &blocks[1]);
}

/// [`add_block`] for a block of which only the first value is not 0.
pub(super) fn add_flat(area: &mut [u8], at: usize, value: i16) {
    let change = (i32::from(value) + 4) >> 3;
    for row in area[at..].chunks_mut(AREA).take(4) {
        for pixel in &mut row[..4] {
            *pixel = (i32::from(*pixel) + change).clamp(0, 255) as u8;
        }
    }
}

/// Fills `SIDE` rows with the row above, each shifted by how much the pixel to its left differs from the corner.
pub(super) fn true_motion<const SIDE: usize>(area: &mut [u8], at: usize) {
    let (above, rows) = area.split_at_mut(at - 1);
    let above = &above[at - AREA - 1..];
    let corner = i32::from(above[0]);
    for row in rows.chunks_mut(AREA).take(SIDE) {
        let step = i32::from(row[0]) - corner;
        for (pixel, above) in row[1..].iter_mut().zip(&above[1..=SIDE]) {
            *pixel = (i32::from(*above) + step).clamp(0, 255) as u8;
        }
    }
}

fn clip(value: i32) -> i32 {
    value.clamp(-128, 127)
}

fn moved(pixel: u8, by: i32) -> u8 {
    (i32::from(pixel) + by).clamp(0, 255) as u8
}

fn difference(a: u8, b: u8) -> i32 {
    i32::from(a) - i32::from(b)
}

/// How far the pixels beside the edge have to move. `wide` lets the ones behind them count.
fn step(wide: bool, [p1, p0, q0, q1]: [u8; 4]) -> i32 {
    let outer = if wide { clip(difference(p1, q1)) } else { 0 };
    clip(outer + 3 * difference(q0, p0))
}

/// Moves them, and gives what the right one lost.
fn adjust(p0: &mut u8, q0: &mut u8, step: i32) -> i32 {
    let right = clip(step + 4) >> 3;
    *q0 = moved(*q0, -right);
    *p0 = moved(*p0, clip(step + 3) >> 3);
    right
}

fn small_step([p1, p0, q0, q1]: [u8; 4], limit: u8) -> bool {
    difference(p0, q0).abs() * 2 + difference(p1, q1).abs() / 2 <= i32::from(limit)
}

/// One line of eight pixels across an edge (RFC 6386, section 15.3).
#[inline]
fn normal(line: &mut [u8; 8], strong: bool, limits: &Limits) {
    let [p3, p2, p1, p0, q0, q1, q2, q3] = line;
    let apart = |pairs: &[(u8, u8)], limit: u8| pairs.iter().any(|(a, b)| a.abs_diff(*b) > limit);
    let near = [*p1, *p0, *q0, *q1];
    let beside = [(*p1, *p0), (*q1, *q0)];
    let behind = [(*p3, *p2), (*p2, *p1), (*q3, *q2), (*q2, *q1)];
    let edge = if strong { limits.outer } else { limits.inner };
    if !small_step(near, edge) || apart(&beside, limits.interior) || apart(&behind, limits.interior) {
        return;
    }
    let rough = apart(&beside, limits.rough);
    if strong && !rough {
        let step = step(true, near);
        for (p, q, part) in [(p0, q0, 27), (p1, q1, 18), (p2, q2, 9)] {
            let change = (part * step + 63) >> 7;
            *q = moved(*q, -change);
            *p = moved(*p, change);
        }
    } else {
        let change = (adjust(p0, q0, step(rough, near)) + 1) >> 1;
        if !rough {
            *q1 = moved(*q1, -change);
            *p1 = moved(*p1, change);
        }
    }
}

/// The filter of section 15.2.
fn simple(line: &mut [u8; 8], strong: bool, limits: &Limits) {
    let [_, _, p1, p0, q0, q1, _, _] = line;
    let near = [*p1, *p0, *q0, *q1];
    if small_step(near, if strong { limits.outer } else { limits.inner }) {
        adjust(p0, q0, step(true, near));
    }
}

/// Smooths the edges of a square of `SIDE` pixels: its left and its upper one, and those every 4 pixels inside.
fn smooth<const SIDE: usize, const SIMPLE: bool>(
    plane: &mut [u8],
    [at, stride]: [usize; 2],
    edges: Edges,
    limits: &Limits,
) {
    for (outer, along, across) in [(edges.left, stride, 1), (edges.top, 1, stride)] {
        let end = if edges.inner { SIDE } else { 4 };
        for edge in (0..end).step_by(4).filter(|edge| *edge > 0 || outer) {
            for index in 0..SIDE {
                let start = at + edge * across + index * along - 4 * across;
                let part = &mut plane[start..start + 7 * across + 1];
                let mut line: [u8; 8] = std::array::from_fn(|index| part[index * across]);
                if SIMPLE {
                    simple(&mut line, edge == 0, limits);
                } else {
                    normal(&mut line, edge == 0, limits);
                }
                for index in 1..7 {
                    part[index * across] = line[index];
                }
            }
        }
    }
}

pub(super) fn filter_luma(plane: &mut [u8], at: usize, stride: usize, edges: Edges, limits: &Limits) {
    smooth::<16, false>(plane, [at, stride], edges, limits);
}

pub(super) fn filter_chroma(planes: [&mut [u8]; 2], at: usize, stride: usize, edges: Edges, limits: &Limits) {
    for plane in planes {
        smooth::<8, false>(plane, [at, stride], edges, limits);
    }
}

pub(super) fn filter_simple(plane: &mut [u8], at: usize, stride: usize, edges: Edges, limits: &Limits) {
    smooth::<16, true>(plane, [at, stride], edges, limits);
}

/// Sixteen pixels of one row. `chroma` has the nearer and the farther row of both planes, each from one value before
/// the first pixel's.
pub(super) fn colour(luma: &[u8; 16], chroma: [&[u8; 10]; 4], alpha: &[u8; 16], out: &mut [u8; 64]) {
    let [u, u_far, v, v_far] = chroma;
    let mix = |near: &[u8; 10], far: &[u8; 10], at: usize| {
        let sum = |at: usize| 3 * u32::from(near[at]) + u32::from(far[at]);
        (3 * sum(at / 2 + 1) + sum(at / 2 + 2 * (at % 2)) + 8) >> 4
    };
    for (at, pixel) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (u, v) = (mix(u, u_far, at), mix(v, v_far, at));
        let part = |value: u32, factor: u32| ((value * factor) >> 8) as i32;
        let grey = part(u32::from(luma[at]), 19077);
        let byte = |value: i32| (value >> 6).clamp(0, 255) as u8;
        *pixel = [
            byte(grey + part(v, 26149) - 14234),
            byte(grey - part(u, 6419) - part(v, 13320) + 8708),
            byte(grey + part(u, 33050) - 17685),
            alpha[at],
        ];
    }
}
