//! Scaling decoded pictures down with whole pixels: each new pixel is one of the old ones, or the mean of those it
//! covers. Colours are BT.601 limited range in 8.8 fixed point.

use crate::avx2::Avx2;
use crate::picture::Layout;

/// Which colour comes first in the four bytes of a pixel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum First {
    Red,
    Blue,
}

/// `out` in fixed point from samples of 0 to 255, opaque.
fn write_colours(out: &mut [[u8; 4]], luma: &[i32], cb: &[i32], cr: &[i32], first: First, fast: Option<Avx2>) {
    let done = fast.map_or(0, |fast| fast.limited_colours(out, luma, cb, cr, first == First::Blue));
    let samples = luma.iter().zip(cb).zip(cr);
    for (out, ((luma, cb), cr)) in out.iter_mut().zip(samples).skip(done) {
        let (c, d, e) = ((luma - 16) * 298 + 128, cb - 128, cr - 128);
        let [red, green, blue] =
            [c + 409 * e, c - 100 * d - 208 * e, c + 516 * d].map(|colour| (colour >> 8).clamp(0, 255) as u8);
        *out = match first {
            First::Red => [red, green, blue, 255],
            First::Blue => [blue, green, red, 255],
        };
    }
}

/// The planes of a picture in 4:2:0, one row at a time.
struct Planes<'a> {
    luma: &'a [u8],
    chroma: &'a [u8],
    width: usize,
    chroma_width: usize,
    /// Cb and Cr by turns in each row. Else all of Cb comes first.
    paired: bool,
}

impl<'a> Planes<'a> {
    /// `None` when `data` is not that of such a picture.
    fn new(data: &'a [u8], layout: Layout, (width, height): (usize, usize)) -> Option<Self> {
        let paired = match layout {
            Layout::Nv12 => true,
            Layout::I420 => false,
            _ => return None,
        };
        let chroma_width = width.div_ceil(2);
        let (luma, chroma) = data.split_at_checked(width.checked_mul(height)?)?;
        let whole = chroma_width.checked_mul(height.div_ceil(2))?.checked_mul(2)?;
        (width > 0 && height > 0 && chroma.len() == whole).then_some(Self { luma, chroma, width, chroma_width, paired })
    }

    fn luma(&self, y: usize) -> &'a [u8] {
        &self.luma[y * self.width..][..self.width]
    }

    fn pairs(&self, y: usize) -> &'a [u8] {
        &self.chroma[y * self.chroma_width * 2..][..self.chroma_width * 2]
    }

    fn cb_cr(&self, y: usize) -> [&'a [u8]; 2] {
        let (cb, cr) = self.chroma.split_at(self.chroma.len() / 2);
        [cb, cr].map(|plane| &plane[y * self.chroma_width..][..self.chroma_width])
    }
}

/// A picture of `from` in `layout`, scaled down to `to`: every new pixel is the old one at its place. `None` when the
/// sizes do not fit the bytes, a side would grow or be 0, or the picture has no luma and chroma.
pub fn nearest(
    data: &[u8],
    layout: Layout,
    from: (u32, u32),
    to: (u32, u32),
    first: First,
) -> Option<Vec<u8>> {
    nearest_with(data, layout, from, to, first, Avx2::new())
}

fn nearest_with(
    data: &[u8],
    layout: Layout,
    from: (u32, u32),
    to: (u32, u32),
    first: First,
    fast: Option<Avx2>,
) -> Option<Vec<u8>> {
    let [width, height, new_width, new_height] = [from.0, from.1, to.0, to.1].map(|side| side as usize);
    let planes = Planes::new(data, layout, (width, height))?;
    if new_width == 0 || new_height == 0 || new_width > width || new_height > height {
        return None;
    }
    let mut out = vec![0; new_width * new_height * 4];
    let columns: Vec<usize> = (0..new_width).map(|x| x * width / new_width).collect();
    let [mut luma, mut cb, mut cr] = [(); 3].map(|()| vec![0; new_width]);
    for (y, out) in out.chunks_exact_mut(new_width * 4).enumerate() {
        let y = y * height / new_height;
        let row = planes.luma(y);
        for (luma, x) in luma.iter_mut().zip(&columns) {
            *luma = i32::from(row[*x]);
        }
        if planes.paired {
            let pairs = planes.pairs(y / 2).as_chunks::<2>().0;
            for ((cb, cr), x) in cb.iter_mut().zip(&mut cr).zip(&columns) {
                [*cb, *cr] = pairs[x / 2].map(i32::from);
            }
        } else {
            let [cb_row, cr_row] = planes.cb_cr(y / 2);
            for ((cb, cr), x) in cb.iter_mut().zip(&mut cr).zip(&columns) {
                (*cb, *cr) = (i32::from(cb_row[x / 2]), i32::from(cr_row[x / 2]));
            }
        }
        write_colours(out.as_chunks_mut::<4>().0, &luma, &cb, &cr, first, fast);
    }
    Some(out)
}

/// The columns each new sample covers.
struct Columns {
    /// Where they start and where they end, of `len` columns.
    from: Vec<u32>,
    to: Vec<u32>,
    /// How many they are.
    count: Vec<f32>,
    widest: usize,
    len: usize,
}

impl Columns {
    fn new(ranges: impl Iterator<Item = (usize, usize)>, len: usize) -> Self {
        let (from, to): (Vec<u32>, Vec<u32>) = ranges.map(|(from, to)| (from as u32, to as u32)).unzip();
        let count: Vec<u32> = from.iter().zip(&to).map(|(from, to)| to - from).collect();
        let widest = count.iter().max().map_or(0, |count| *count as usize);
        Self { from, to, count: count.into_iter().map(|count| count as f32).collect(), widest, len }
    }

    /// Means over the covered columns of `sums`, which holds the sums of `rows` rows and becomes the sums up to each
    /// column.
    fn means(&self, out: &mut [i32], sums: &mut [u32], rows: usize, fast: Option<Avx2>) {
        debug_assert_eq!(sums.len(), self.len + 1);
        // Sums that go over the edge do so in both of two that are subtracted.
        let (done, mut sum) = fast.map_or((0, 0), |fast| fast.sums_before(sums));
        for value in sums.iter_mut().skip(done) {
            sum = sum.wrapping_add(std::mem::replace(value, sum));
        }
        // Up to there an `f32` holds every sum, and a quotient never rounds up to the next whole number.
        let fast = fast.filter(|_| self.widest * rows <= 1 << 14);
        let done = fast.map_or(0, |fast| fast.means(out, sums, [&self.from, &self.to], &self.count, rows as f32));
        let ranges = self.from.iter().zip(&self.to);
        for (out, (from, to)) in out.iter_mut().zip(ranges).skip(done) {
            let sum = sums[*to as usize].wrapping_sub(sums[*from as usize]);
            *out = (sum / ((to - from) * rows as u32)) as i32;
        }
    }
}

/// `sums[i] += row[i]`
fn add_row(sums: &mut [u32], row: &[u8], fast: Option<Avx2>) {
    let done = fast.map_or(0, |fast| fast.add_bytes(sums, row));
    for (sum, value) in sums.iter_mut().zip(row).skip(done) {
        *sum += u32::from(*value);
    }
}

/// [`add_row`] for a row of pairs.
fn add_pairs(first: &mut [u32], second: &mut [u32], row: &[u8], fast: Option<Avx2>) {
    let done = fast.map_or(0, |fast| fast.add_pairs(first, second, row));
    let sums = first.iter_mut().zip(second);
    for ((first, second), pair) in sums.zip(row.as_chunks::<2>().0).skip(done) {
        *first += u32::from(pair[0]);
        *second += u32::from(pair[1]);
    }
}

/// Like [`nearest`], but every new pixel is the mean of those it covers, brightness and colour each in their plane, so
/// thin lines and text stay.
pub fn area(data: &[u8], layout: Layout, from: (u32, u32), to: (u32, u32), first: First) -> Option<Vec<u8>> {
    area_with(data, layout, from, to, first, Avx2::new())
}

fn area_with(
    data: &[u8],
    layout: Layout,
    from: (u32, u32),
    to: (u32, u32),
    first: First,
    fast: Option<Avx2>,
) -> Option<Vec<u8>> {
    let [width, height, new_width, new_height] = [from.0, from.1, to.0, to.1].map(|side| side as usize);
    let planes = Planes::new(data, layout, (width, height))?;
    if new_width == 0 || new_height == 0 || new_width > width || new_height > height {
        return None;
    }
    let edges = |at: usize, new: usize, old: usize| (at * old / new, (at + 1) * old / new);
    let halves = |(from, to): (usize, usize)| (from / 2, to.div_ceil(2));
    let columns = Columns::new((0..new_width).map(|x| edges(x, new_width, width)), width);
    let chroma_columns =
        Columns::new((0..new_width).map(|x| halves(edges(x, new_width, width))), planes.chroma_width);
    let mut out = vec![0; new_width * new_height * 4];
    let [mut luma, mut cb, mut cr] = [(); 3].map(|()| vec![0; new_width]);
    let mut luma_sums = vec![0; width + 1];
    let [mut cb_sums, mut cr_sums] = [(); 2].map(|()| vec![0; planes.chroma_width + 1]);
    for (y, out) in out.chunks_exact_mut(new_width * 4).enumerate() {
        let rows = edges(y, new_height, height);
        let chroma_rows = halves(rows);
        luma_sums.fill(0);
        for y in rows.0..rows.1 {
            add_row(&mut luma_sums, planes.luma(y), fast);
        }
        cb_sums.fill(0);
        cr_sums.fill(0);
        for y in chroma_rows.0..chroma_rows.1 {
            if planes.paired {
                add_pairs(&mut cb_sums, &mut cr_sums, planes.pairs(y), fast);
            } else {
                let [cb, cr] = planes.cb_cr(y);
                add_row(&mut cb_sums, cb, fast);
                add_row(&mut cr_sums, cr, fast);
            }
        }
        columns.means(&mut luma, &mut luma_sums, rows.1 - rows.0, fast);
        for (out, sums) in [(&mut cb, &mut cb_sums), (&mut cr, &mut cr_sums)] {
            chroma_columns.means(out, sums, chroma_rows.1 - chroma_rows.0, fast);
        }
        write_colours(out.as_chunks_mut::<4>().0, &luma, &cb, &cr, first, fast);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colour(luma: i32, cb: i32, cr: i32, first: First) -> [u8; 4] {
        let (c, d, e) = ((luma - 16) * 298, cb - 128, cr - 128);
        let byte = |value: i32| value.clamp(0, 255) as u8;
        let red = byte((c + 409 * e + 128) >> 8);
        let green = byte((c - 100 * d - 208 * e + 128) >> 8);
        let blue = byte((c + 516 * d + 128) >> 8);
        if first == First::Red { [red, green, blue, 255] } else { [blue, green, red, 255] }
    }

    /// Pixel by pixel, straight from the bytes. `mean` gives [`area`], else it is [`nearest`].
    fn reference(
        data: &[u8],
        layout: Layout,
        (width, height): (usize, usize),
        (new_width, new_height): (usize, usize),
        first: First,
        mean: bool,
    ) -> Vec<u8> {
        let (chroma_width, plane) = (width.div_ceil(2), width * height);
        let half = chroma_width * height.div_ceil(2);
        let chroma = |x: usize, y: usize, cr: usize| match layout {
            Layout::Nv12 => data[plane + (y * chroma_width + x) * 2 + cr],
            _ => data[plane + half * cr + y * chroma_width + x],
        };
        let average = |[x0, x1, y0, y1]: [usize; 4], at: &dyn Fn(usize, usize) -> u8| {
            let sum: u64 = (y0..y1).flat_map(|y| (x0..x1).map(move |x| u64::from(at(x, y)))).sum();
            (sum / ((x1 - x0) * (y1 - y0)) as u64) as i32
        };
        let mut out = Vec::new();
        for y in 0..new_height {
            let (y0, y1) = (y * height / new_height, (y + 1) * height / new_height);
            for x in 0..new_width {
                let (x0, x1) = (x * width / new_width, (x + 1) * width / new_width);
                let (x1, y1) = if mean { (x1, y1) } else { (x0 + 1, y0 + 1) };
                let small = [x0 / 2, x1.div_ceil(2), y0 / 2, y1.div_ceil(2)];
                out.extend(colour(
                    average([x0, x1, y0, y1], &|x, y| data[y * width + x]),
                    average(small, &|x, y| chroma(x, y, 0)),
                    average(small, &|x, y| chroma(x, y, 1)),
                    first,
                ));
            }
        }
        out
    }

    #[test]
    fn both_give_what_a_pixel_by_pixel_loop_gives() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 20) as usize % below
        };
        for round in 0..400 {
            let most = [3, 40, 200][round % 3];
            let from = (next(most) + 1, next(most) + 1);
            let to = if round % 5 == 0 { from } else { (next(from.0) + 1, next(from.1) + 1) };
            let layout = [Layout::Nv12, Layout::I420][round % 2];
            let first = [First::Red, First::Blue][round / 2 % 2];
            let size = |(width, height): (usize, usize)| (width as u32, height as u32);
            let data: Vec<u8> = (0..layout.len(from.0 as u32, from.1 as u32).unwrap())
                .map(|_| if round % 4 == 3 { [0, 255][next(2)] } else { next(256) as u8 })
                .collect();
            for fast in [None, Avx2::new()] {
                let near = nearest_with(&data, layout, size(from), size(to), first, fast).unwrap();
                assert!(near == reference(&data, layout, from, to, first, false), "{from:?} {to:?} {layout:?}");
                let mean = area_with(&data, layout, size(from), size(to), first, fast).unwrap();
                assert!(mean == reference(&data, layout, from, to, first, true), "{from:?} {to:?} {layout:?}");
            }
        }
    }

    #[test]
    fn a_mean_of_many_is_exact() {
        // More in one mean than the fast loop takes.
        let mut data = vec![235; 640 * 480];
        data.resize(640 * 480 * 3 / 2, 128);
        for width in [1, 8] {
            let white = area(&data, Layout::I420, (640, 480), (width, 1), First::Red);
            assert_eq!(white, Some(vec![255; width as usize * 4]));
        }
        // As many as it takes, one short of a whole number.
        let (mut sums, count) = ([0; 8 * 80 + 1], 80 * 204);
        let columns = Columns::new((0..8).map(|x| (x * 80, (x + 1) * 80)), 640);
        for level in 1..=255 {
            for fast in [None, Avx2::new()] {
                sums.fill(0);
                for x in 0..8 {
                    sums[x * 80] = level * count - 1;
                }
                let mut out = [0; 8];
                columns.means(&mut out, &mut sums, 204, fast);
                assert_eq!(out, [level as i32 - 1; 8]);
            }
        }
    }

    #[test]
    fn sizes_that_do_not_fit_give_nothing() {
        let data = vec![128; 8 * 4 * 3 / 2];
        for scale in [nearest, area] {
            assert!(scale(&data, Layout::I420, (8, 4), (8, 4), First::Red).is_some());
            assert!(scale(&data[1..], Layout::I420, (8, 4), (4, 2), First::Red).is_none());
            assert!(scale(&data, Layout::I420, (8, 4), (9, 4), First::Red).is_none());
            assert!(scale(&data, Layout::I420, (8, 4), (0, 4), First::Red).is_none());
            assert!(scale(&data, Layout::I420, (0, 0), (0, 0), First::Red).is_none());
            assert!(scale(&data, Layout::I420, (u32::MAX, u32::MAX), (4, 2), First::Red).is_none());
            assert!(scale(&data, Layout::Rgba, (8, 4), (4, 2), First::Red).is_none());
        }
    }
}
