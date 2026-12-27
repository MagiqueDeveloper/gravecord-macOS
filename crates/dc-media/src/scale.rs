//! Scales pictures to the same bytes as the `image` crate's `resize`. It lives here because every avatar and every frame
//! of an animated picture goes through it and this crate is built for speed.

use crate::avx2::Avx2;

/// How the pixels around a point are weighed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Triangle,
    CatmullRom,
}

impl Filter {
    /// How far it reaches, in pixels of the smaller side.
    fn reach(self) -> f32 {
        match self {
            Self::Triangle => 1.,
            Self::CatmullRom => 2.,
        }
    }

    fn weight(self, far: f32) -> f32 {
        let far = far.abs();
        match self {
            Self::Triangle if far < 1. => 1. - far,
            Self::CatmullRom if far < 1. => (9. * (far * far * far) - 15. * (far * far) + 6.) / 6.,
            Self::CatmullRom if far < 2. => {
                (-3. * (far * far * far) + 15. * (far * far) - 24. * far + 12.) / 6.
            }
            _ => 0.,
        }
    }

    /// The source pixels an output pixel is made of along one side: where they start, and their weights.
    fn weigh(self, out: usize, ratio: f32, side: usize, weights: &mut Vec<f32>) -> usize {
        let spread = ratio.max(1.);
        let reach = self.reach() * spread;
        let at = (out as f32 + 0.5) * ratio;
        let first = ((at - reach).floor() as i64).clamp(0, side as i64 - 1);
        let last = ((at + reach).ceil() as i64).clamp(first + 1, side as i64);
        let centre = at - 0.5;
        weights.clear();
        weights.extend((first..last).map(|index| self.weight((index as f32 - centre) / spread)));
        let sum = weights.iter().fold(0., |sum, weight| sum + weight);
        for weight in weights {
            *weight /= sum;
        }
        first as usize
    }
}

/// Multiplies the colours of RGBA pixels by their alpha. Returns whether any pixel was not opaque.
pub fn premultiply(pixels: &mut [u8]) -> bool {
    let (eights, rest) = pixels.as_chunks_mut::<32>();
    match Avx2::new() {
        Some(fast) => fast.premultiply(eights) | premultiply_each(rest),
        None => premultiply_each(pixels),
    }
}

fn premultiply_each(pixels: &mut [u8]) -> bool {
    let mut clear = false;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha < 255 {
            clear = true;
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
    }
    clear
}

/// From here on an `f32` has no fraction, so adding it rounds to a whole number, which its lowest bits then hold.
const WHOLE: f32 = 8_388_608.;

/// A sum of weighted bytes as a byte, halves up.
#[inline(always)]
fn byte(sum: f32) -> u32 {
    let sum = sum.clamp(0., 255.);
    // This rounds halves to even: those that went down go up.
    let near = (sum + WHOLE) - WHOLE;
    let near = if sum - near >= 0.5 { near + 1. } else { near };
    (near + WHOLE).to_bits() & 255
}

#[inline(always)]
fn add(sum: [f32; 4], pixel: [u8; 4], weight: f32) -> [f32; 4] {
    std::array::from_fn(|channel| sum[channel] + f32::from(pixel[channel]) * weight)
}

/// `src`, premultiplied RGBA of `from`, scaled down to `to` with the triangle filter. `clear` gives the colours back
/// straight. `None` when the sizes do not fit the bytes or a side would grow.
pub fn scale_down(src: &[u8], from: (u32, u32), to: (u32, u32), clear: bool) -> Option<Vec<u8>> {
    if to.0 > from.0 || to.1 > from.1 {
        return None;
    }
    let mut out = resize(src, from, to, Filter::Triangle)?;
    if clear {
        straighten(&mut out);
    }
    Some(out)
}

/// Undoes [`premultiply`], as far as the bytes still tell.
pub fn straighten(pixels: &mut [u8]) {
    let (eights, rest) = pixels.as_chunks_mut::<32>();
    match Avx2::new() {
        Some(fast) => {
            fast.straighten(eights);
            straighten_each(rest);
        }
        None => straighten_each(pixels),
    }
}

fn straighten_each(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha > 0 && alpha < 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
}

/// `src`, four bytes a pixel, scaled from `from` to `to`, each channel for itself. `None` when a side is 0 or `from`
/// does not fit the bytes.
pub fn resize(src: &[u8], from: (u32, u32), to: (u32, u32), filter: Filter) -> Option<Vec<u8>> {
    resize_with(src, from, to, filter, true)
}

fn resize_with(
    src: &[u8],
    from: (u32, u32),
    to: (u32, u32),
    filter: Filter,
    avx2: bool,
) -> Option<Vec<u8>> {
    let [width, height, new_width, new_height] = [from.0, from.1, to.0, to.1].map(|side| side as usize);
    let line = width.checked_mul(4)?;
    if [line, height, new_width, new_height].contains(&0) || line.checked_mul(height) != Some(src.len()) {
        return None;
    }
    if from == to {
        return Some(src.to_vec());
    }
    let mut out = vec![0; new_width.checked_mul(new_height)?.checked_mul(4)?];
    let fast = if avx2 { Avx2::new() } else { None };
    let across = width as f32 / new_width as f32;
    let down = height as f32 / new_height as f32;
    let mut weights = Vec::new();
    // Every column's weights in one list, and per column where its pixels and its weights start.
    let mut column_weights = Vec::new();
    let columns: Vec<(usize, usize, usize)> = (0..new_width)
        .map(|x| {
            let first = filter.weigh(x, across, width, &mut weights);
            let start = column_weights.len();
            column_weights.extend_from_slice(&weights);
            (first, start, column_weights.len())
        })
        .collect();
    let mut sums = vec![[0f32; 4]; width];
    for (y, out) in out.chunks_exact_mut(new_width * 4).enumerate() {
        let first = filter.weigh(y, down, height, &mut weights);
        let rows = &src[first * line..(first + weights.len()) * line];
        if let Some(fast) = fast {
            fast.add_rows(sums.as_flattened_mut(), rows, &weights);
            fast.add_columns(out.as_chunks_mut::<4>().0, &sums, &columns, &column_weights);
            continue;
        }
        let mut rows = rows.chunks_exact(line);
        sums.fill([0.; 4]);
        let (fours, rest) = weights.as_chunks::<4>();
        for four in fours {
            let [a, b, c, d] = [(); 4].map(|()| rows.next().unwrap_or_default().as_chunks::<4>().0);
            for ((((sum, a), b), c), d) in sums.iter_mut().zip(a).zip(b).zip(c).zip(d) {
                *sum = add(add(add(add(*sum, *a, four[0]), *b, four[1]), *c, four[2]), *d, four[3]);
            }
        }
        for (weight, row) in rest.iter().zip(rows) {
            for (sum, pixel) in sums.iter_mut().zip(row.as_chunks::<4>().0) {
                *sum = add(*sum, *pixel, *weight);
            }
        }
        for (pixel, (first, start, end)) in out.as_chunks_mut::<4>().0.iter_mut().zip(&columns) {
            let mut sum = [0f32; 4];
            for (part, weight) in sums[*first..].iter().zip(&column_weights[*start..*end]) {
                sum = std::array::from_fn(|channel| sum[channel] + part[channel] * weight);
            }
            *pixel = sum.map(|sum| byte(sum) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::webp::tests::Random;
    use image::{RgbaImage, imageops};

    #[test]
    fn a_flat_picture_stays_flat_and_sizes_that_do_not_fit_are_refused() {
        let src = [200u8; 64];
        assert_eq!(scale_down(&src, (4, 4), (2, 3), false), Some(vec![200; 24]));
        assert_eq!(scale_down(&src, (4, 4), (4, 4), false), Some(src.to_vec()));
        assert_eq!(scale_down(&src, (4, 5), (2, 2), false), None);
        assert_eq!(scale_down(&src, (4, 4), (8, 4), false), None);
        assert_eq!(scale_down(&src, (4, 4), (0, 4), false), None);
        assert_eq!(scale_down(&[], (0, 0), (0, 0), false), None);
        for filter in [Filter::Triangle, Filter::CatmullRom] {
            assert_eq!(resize(&src, (4, 4), (9, 3), filter), Some(vec![200; 108]));
            assert_eq!(resize(&src, (4, 4), (4, 0), filter), None);
            assert_eq!(resize(&src, (3, 4), (4, 4), filter), None);
            assert_eq!(resize(&src, (u32::MAX, u32::MAX), (4, 4), filter), None);
        }
    }

    #[test]
    fn alpha_goes_in_and_out_as_pixel_by_pixel() {
        let mut every: Vec<u8> = (0..=u16::MAX)
            .map(u16::to_le_bytes)
            .flat_map(|[colour, alpha]| [colour, 255 - colour, colour ^ alpha, alpha])
            .collect();
        // Not a whole number of eights, and the last ones are opaque.
        every.extend([[9, 200, 31, 77], [255, 0, 1, 255], [1, 2, 3, 0]].as_flattened());
        for src in [&every[..], &every[every.len() - 4 * 40..every.len() - 12], &every[..20], &[]] {
            let (mut ours, mut wanted) = (src.to_vec(), src.to_vec());
            assert_eq!(premultiply(&mut ours), premultiply_each(&mut wanted));
            assert!(ours == wanted);
            let (mut ours, mut wanted) = (src.to_vec(), src.to_vec());
            straighten(&mut ours);
            straighten_each(&mut wanted);
            assert!(ours == wanted);
        }
    }

    #[test]
    fn halves_round_up() {
        let sums = [-7., 0., 0.49, 0.5, 1.5, 2.5, 254.5, 255.3, 9000.];
        assert_eq!(sums.map(byte), [0, 0, 0, 1, 2, 3, 255, 255, 255]);
    }

    /// Any size to any other, noise and flat areas with hard edges, which make the sharp filter overshoot.
    #[test]
    fn every_picture_gets_the_bytes_of_the_image_crates_resize() {
        let mut random = Random(11);
        for round in 0..400 {
            let most = [3, 40, 150][round % 3];
            let [width, height, to_width, to_height] = [(); 4].map(|()| 1 + random.below(most) as u32);
            let mut src = vec![0; (width * height * 4) as usize];
            if round % 2 == 0 {
                random.pixels(&mut src);
            } else {
                for pixel in src.chunks_exact_mut(4) {
                    let value = if random.below(5) == 0 { [255; 4] } else { [0, 0, 255, 255] };
                    pixel.copy_from_slice(&value);
                }
            }
            let picture = RgbaImage::from_raw(width, height, src.clone()).unwrap();
            for (filter, theirs) in [
                (Filter::Triangle, imageops::FilterType::Triangle),
                (Filter::CatmullRom, imageops::FilterType::CatmullRom),
            ] {
                let ours = resize(&src, (width, height), (to_width, to_height), filter).unwrap();
                let theirs = imageops::resize(&picture, to_width, to_height, theirs).into_raw();
                assert!(ours == theirs, "{filter:?} {width}x{height} to {to_width}x{to_height}");
                let plain = resize_with(&src, (width, height), (to_width, to_height), filter, false);
                assert!(plain.unwrap() == theirs, "{filter:?} {width}x{height} to {to_width}x{to_height}, plain");
            }
        }
    }
}
