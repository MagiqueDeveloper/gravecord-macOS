//! What a 4x4 block is guessed from: the pixels above it and to its left (RFC 6386, section 12.3).

pub(super) const DC: u8 = 0;
pub(super) const TRUE_MOTION: u8 = 1;
pub(super) const VERTICAL: u8 = 2;
pub(super) const HORIZONTAL: u8 = 3;
pub(super) const LEFT_DOWN: u8 = 4;
pub(super) const RIGHT_DOWN: u8 = 5;
pub(super) const VERTICAL_RIGHT: u8 = 6;
pub(super) const VERTICAL_LEFT: u8 = 7;
pub(super) const HORIZONTAL_DOWN: u8 = 8;
pub(super) const HORIZONTAL_UP: u8 = 9;

/// All bits but the highest of each byte.
const REST: u128 = u128::from_ne_bytes([0x7f; 16]);

fn four(pixel: u32) -> u32 {
    (pixel & 255) * 0x0101_0101
}

/// The four rows of a block. `left` goes from top to bottom, `above` on to the four pixels beside the block.
#[inline]
pub(super) fn guess(mode: u8, corner: u8, left: [u8; 4], above: [u8; 8]) -> [u32; 4] {
    match mode {
        DC => {
            let sum: u32 = left.iter().chain(&above[..4]).map(|pixel| u32::from(*pixel)).sum();
            return [four((sum + 4) >> 3); 4];
        }
        TRUE_MOTION => {
            let [a, b, c, d, ..] = above.map(i32::from);
            return left.map(|left| {
                let step = i32::from(left) - i32::from(corner);
                u32::from_le_bytes([a, b, c, d].map(|above| (above + step).clamp(0, 255) as u8))
            });
        }
        _ => {}
    }
    // The edge as one line, from the lowest pixel on the left over the corner to the last one above, which is doubled.
    // `twos` holds the mean of every pixel and its next one, `threes` that of three with the middle one twice.
    let [l0, l1, l2, l3] = left;
    let edge = u128::from(u32::from_le_bytes([l3, l2, l1, l0]))
        | u128::from(corner) << 32
        | u128::from(u64::from_le_bytes(above)) << 40
        | u128::from(above[7]) << 104;
    let (next, after) = (edge >> 8, edge >> 16);
    let up = |a: u128, b: u128| (a | b) - (((a ^ b) >> 1) & REST);
    let twos = up(edge, next);
    let threes = up((edge & after) + (((edge ^ after) >> 1) & REST), next);
    let two = |at: u32| (twos >> (8 * at)) as u32;
    let three = |at: u32| (threes >> (8 * at)) as u32;
    // The next row down of the two modes that lean to the right: one more pixel comes in at its start.
    let lean = |row: u32, first: u32| row << 8 | first & 255;
    let ending = |row: u32, last: u32| row & 0xff_ffff | last << 24;
    let pair = |two: u32, three: u32| two & 255 | (three & 255) << 8;
    // The mean at the lower end, where the last pixel counts for the one below it too.
    let foot = (u32::from(l2) + 3 * u32::from(l3) + 2) >> 2;
    match mode {
        VERTICAL => [three(4); 4],
        HORIZONTAL => [three(2), three(1), three(0), foot].map(four),
        LEFT_DOWN => [three(5), three(6), three(7), three(8)],
        RIGHT_DOWN => [three(3), three(2), three(1), three(0)],
        VERTICAL_RIGHT => [two(4), three(3), lean(two(4), three(2)), lean(three(3), three(1))],
        VERTICAL_LEFT => [two(5), three(5), ending(two(6), three(9)), ending(three(6), three(10))],
        HORIZONTAL_DOWN => {
            let [a, b, c, d] = [0, 1, 2, 3].map(|at| pair(two(at), three(at)));
            [d | three(4) << 16, c | d << 16, b | c << 16, a | b << 16]
        }
        // HORIZONTAL_UP
        _ => {
            let (a, b, c) = (pair(two(2), three(1)), pair(two(1), three(0)), pair(two(0), foot));
            let flat = four(u32::from(l3));
            [a | b << 16, b | c << 16, c | flat << 16, flat]
        }
    }
}
