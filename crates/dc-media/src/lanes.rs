//! Eight numbers at a time, with AVX2 or without: the loops over them are written once and give the same bits both ways.
//! They are spelled out like this because the compiler makes no use of such instructions in a build whose last crate is
//! compiled for size.
//!
//! Everything between [`run`] and the methods of [`Lanes`] has to be `#[inline(always)]`: only what ends up inside
//! [`run`]'s AVX2 function is compiled for it.
#![allow(unsafe_code)]

use crate::avx2::Avx2;

/// Eight `f32`s and what can be done with them.
pub(crate) trait Lanes: Copy {
    type Eight: Copy;
    fn set(self, value: f32) -> Self::Eight;
    fn load(self, values: &[f32; 8]) -> Self::Eight;
    fn store(self, value: Self::Eight, to: &mut [f32; 8]);
    fn add(self, a: Self::Eight, b: Self::Eight) -> Self::Eight;
    fn sub(self, a: Self::Eight, b: Self::Eight) -> Self::Eight;
    fn mul(self, a: Self::Eight, b: Self::Eight) -> Self::Eight;
    fn div(self, a: Self::Eight, b: Self::Eight) -> Self::Eight;
    /// The smaller ones, those of `b` where they are equal.
    fn min(self, a: Self::Eight, b: Self::Eight) -> Self::Eight;
    /// The larger ones, those of `b` where they are equal.
    fn max(self, a: Self::Eight, b: Self::Eight) -> Self::Eight;
    /// `a`, but 0 where it is less than `least`.
    fn or_zero(self, a: Self::Eight, least: Self::Eight) -> Self::Eight;
    fn all_above(self, a: Self::Eight, limit: Self::Eight) -> bool;
    /// The numbers of `row` at the eight places.
    fn pick(self, row: &[f32], places: &[u32; 8]) -> Self::Eight;
    /// Red, green and blue of the pixels of `row` at the eight places.
    fn pick_colours(self, row: &[[u8; 4]], places: &[u32; 8]) -> [Self::Eight; 3];
    /// Red, green and blue of eight pixels.
    fn colours(self, pixels: &[[u8; 4]; 8]) -> [Self::Eight; 3];
    /// Red, green and blue of sixteen pixels, those of each two added up.
    fn pairs(self, pixels: &[[u8; 4]; 16]) -> [Self::Eight; 3];
    /// Writes opaque pixels, the colours rounded and kept within 0 to 255.
    fn put_colours(self, colours: [Self::Eight; 3], to: &mut [[u8; 4]; 8]);

    /// `a * (1 - far) + b * far`
    #[inline(always)]
    fn mix(self, a: Self::Eight, b: Self::Eight, near: Self::Eight, far: Self::Eight) -> Self::Eight {
        self.add(self.mul(a, near), self.mul(b, far))
    }

    /// The numbers from `at` on, with zeros after the end.
    #[inline(always)]
    fn load_at(self, values: &[f32], at: usize) -> Self::Eight {
        let rest = &values[at..];
        if let Some(eight) = rest.first_chunk() {
            return self.load(eight);
        }
        let mut eight = [0.; 8];
        eight[..rest.len()].copy_from_slice(rest);
        self.load(&eight)
    }

    /// Stores from `at` on, as many as there is room for.
    #[inline(always)]
    fn store_at(self, value: Self::Eight, to: &mut [f32], at: usize) {
        let rest = &mut to[at..];
        if let Some(eight) = rest.first_chunk_mut() {
            return self.store(value, eight);
        }
        let mut eight = [0.; 8];
        self.store(value, &mut eight);
        rest.copy_from_slice(&eight[..rest.len()]);
    }
}

/// A loop over eights.
pub(crate) trait Work {
    fn work<L: Lanes>(self, lanes: L);
}

#[cfg(target_arch = "x86_64")]
fn avx2() -> Option<Avx2> {
    #[cfg(test)]
    if tests::PLAIN.load(std::sync::atomic::Ordering::Relaxed) {
        return None;
    }
    Avx2::new()
}

/// Runs `work` with AVX2 where the processor has it.
pub(crate) fn run(work: impl Work) {
    #[cfg(target_arch = "x86_64")]
    if let Some(avx2) = avx2() {
        #[target_feature(enable = "avx2")]
        fn with_avx2(work: impl Work, avx2: Avx2) {
            work.work(avx2);
        }
        // SAFETY: an `Avx2` shows that there is AVX2.
        return unsafe { with_avx2(work, avx2) };
    }
    work.work(Plain);
}

/// Without any special instructions.
#[derive(Clone, Copy)]
pub(crate) struct Plain;

#[inline(always)]
fn each(a: [f32; 8], b: [f32; 8], f: impl Fn(f32, f32) -> f32) -> [f32; 8] {
    std::array::from_fn(|i| f(a[i], b[i]))
}

impl Lanes for Plain {
    type Eight = [f32; 8];
    #[inline(always)]
    fn set(self, value: f32) -> [f32; 8] {
        [value; 8]
    }
    #[inline(always)]
    fn load(self, values: &[f32; 8]) -> [f32; 8] {
        *values
    }
    #[inline(always)]
    fn store(self, value: [f32; 8], to: &mut [f32; 8]) {
        *to = value;
    }
    #[inline(always)]
    fn add(self, a: [f32; 8], b: [f32; 8]) -> [f32; 8] {
        each(a, b, |a, b| a + b)
    }
    #[inline(always)]
    fn sub(self, a: [f32; 8], b: [f32; 8]) -> [f32; 8] {
        each(a, b, |a, b| a - b)
    }
    #[inline(always)]
    fn mul(self, a: [f32; 8], b: [f32; 8]) -> [f32; 8] {
        each(a, b, |a, b| a * b)
    }
    #[inline(always)]
    fn div(self, a: [f32; 8], b: [f32; 8]) -> [f32; 8] {
        each(a, b, |a, b| a / b)
    }
    #[inline(always)]
    fn min(self, a: [f32; 8], b: [f32; 8]) -> [f32; 8] {
        each(a, b, |a, b| if a < b { a } else { b })
    }
    #[inline(always)]
    fn max(self, a: [f32; 8], b: [f32; 8]) -> [f32; 8] {
        each(a, b, |a, b| if a > b { a } else { b })
    }
    #[inline(always)]
    fn or_zero(self, a: [f32; 8], least: [f32; 8]) -> [f32; 8] {
        each(a, least, |a, least| if a >= least { a } else { 0. })
    }
    #[inline(always)]
    fn all_above(self, a: [f32; 8], limit: [f32; 8]) -> bool {
        a.iter().zip(&limit).all(|(a, limit)| a > limit)
    }
    #[inline(always)]
    fn pick(self, row: &[f32], places: &[u32; 8]) -> [f32; 8] {
        places.map(|place| row[place as usize])
    }
    #[inline(always)]
    fn pick_colours(self, row: &[[u8; 4]], places: &[u32; 8]) -> [[f32; 8]; 3] {
        self.colours(&places.map(|place| row[place as usize]))
    }
    #[inline(always)]
    fn colours(self, pixels: &[[u8; 4]; 8]) -> [[f32; 8]; 3] {
        std::array::from_fn(|channel| pixels.map(|pixel| f32::from(pixel[channel])))
    }
    #[inline(always)]
    fn pairs(self, pixels: &[[u8; 4]; 16]) -> [[f32; 8]; 3] {
        std::array::from_fn(|channel| {
            std::array::from_fn(|i| f32::from(pixels[2 * i][channel]) + f32::from(pixels[2 * i + 1][channel]))
        })
    }
    #[inline(always)]
    fn put_colours(self, colours: [[f32; 8]; 3], to: &mut [[u8; 4]; 8]) {
        let [r, g, b] = colours.map(|channel| channel.map(|value| value.round().clamp(0., 255.) as u8));
        *to = std::array::from_fn(|i| [r[i], g[i], b[i], 255]);
    }
}

#[cfg(target_arch = "x86_64")]
mod wide {
    use super::{Avx2, Lanes};
    use std::arch::x86_64::*;

    /// The places as they are, all of them less than `len`.
    #[inline(always)]
    fn inside(_: Avx2, len: usize, places: &[u32; 8]) -> __m256i {
        // SAFETY: the `Avx2` shows that there is AVX2, and the reference is good for reading 32 bytes.
        unsafe {
            let places = _mm256_loadu_si256(places.as_ptr().cast());
            // The smaller of a place and the last one is the place itself. Places are read as signed later on.
            let last = _mm256_set1_epi32(len.min(i32::MAX as usize) as i32 - 1);
            let same = _mm256_cmpeq_epi32(_mm256_min_epu32(places, last), places);
            assert!(len > 0 && _mm256_movemask_epi8(same) == -1);
            places
        }
    }

    /// The first three bytes of each of eight pixels.
    #[inline(always)]
    fn split(_: Avx2, pixels: __m256i) -> [__m256; 3] {
        // SAFETY: the `Avx2` shows that there is AVX2.
        unsafe {
            let low = _mm256_set1_epi32(0xff);
            [
                _mm256_cvtepi32_ps(_mm256_and_si256(pixels, low)),
                _mm256_cvtepi32_ps(_mm256_and_si256(_mm256_srli_epi32::<8>(pixels), low)),
                _mm256_cvtepi32_ps(_mm256_and_si256(_mm256_srli_epi32::<16>(pixels), low)),
            ]
        }
    }

    // SAFETY, for every block here: `self` shows that there is AVX2, and the loads and stores go through references of
    // their size and need no alignment.
    impl Lanes for Avx2 {
        type Eight = __m256;
        #[inline(always)]
        fn set(self, value: f32) -> __m256 {
            unsafe { _mm256_set1_ps(value) }
        }
        #[inline(always)]
        fn load(self, values: &[f32; 8]) -> __m256 {
            unsafe { _mm256_loadu_ps(values.as_ptr()) }
        }
        #[inline(always)]
        fn store(self, value: __m256, to: &mut [f32; 8]) {
            unsafe { _mm256_storeu_ps(to.as_mut_ptr(), value) }
        }
        #[inline(always)]
        fn add(self, a: __m256, b: __m256) -> __m256 {
            unsafe { _mm256_add_ps(a, b) }
        }
        #[inline(always)]
        fn sub(self, a: __m256, b: __m256) -> __m256 {
            unsafe { _mm256_sub_ps(a, b) }
        }
        #[inline(always)]
        fn mul(self, a: __m256, b: __m256) -> __m256 {
            unsafe { _mm256_mul_ps(a, b) }
        }
        #[inline(always)]
        fn div(self, a: __m256, b: __m256) -> __m256 {
            unsafe { _mm256_div_ps(a, b) }
        }
        #[inline(always)]
        fn min(self, a: __m256, b: __m256) -> __m256 {
            unsafe { _mm256_min_ps(a, b) }
        }
        #[inline(always)]
        fn max(self, a: __m256, b: __m256) -> __m256 {
            unsafe { _mm256_max_ps(a, b) }
        }
        #[inline(always)]
        fn or_zero(self, a: __m256, least: __m256) -> __m256 {
            unsafe { _mm256_and_ps(a, _mm256_cmp_ps::<_CMP_GE_OQ>(a, least)) }
        }
        #[inline(always)]
        fn all_above(self, a: __m256, limit: __m256) -> bool {
            unsafe { _mm256_movemask_ps(_mm256_cmp_ps::<_CMP_GT_OQ>(a, limit)) == 0xff }
        }
        #[inline(always)]
        fn pick(self, row: &[f32], places: &[u32; 8]) -> __m256 {
            let places = inside(self, row.len(), places);
            // SAFETY: also, every place is inside the row.
            unsafe { _mm256_i32gather_ps::<4>(row.as_ptr(), places) }
        }
        #[inline(always)]
        fn pick_colours(self, row: &[[u8; 4]], places: &[u32; 8]) -> [__m256; 3] {
            let places = inside(self, row.len(), places);
            // SAFETY: also, every place is inside the row.
            split(self, unsafe { _mm256_i32gather_epi32::<4>(row.as_ptr().cast(), places) })
        }
        #[inline(always)]
        fn colours(self, pixels: &[[u8; 4]; 8]) -> [__m256; 3] {
            split(self, unsafe { _mm256_loadu_si256(pixels.as_ptr().cast()) })
        }
        #[inline(always)]
        fn pairs(self, pixels: &[[u8; 4]; 16]) -> [__m256; 3] {
            unsafe {
                let first = _mm256_loadu_si256(pixels.as_ptr().cast());
                let second = _mm256_loadu_si256(pixels.as_ptr().add(8).cast());
                // The lower and the upper pixel of each two, the order put right at the end.
                let low = _mm256_unpacklo_epi32(first, second);
                let high = _mm256_unpackhi_epi32(first, second);
                let (left, right) = (_mm256_unpacklo_epi32(low, high), _mm256_unpackhi_epi32(low, high));
                let mask = _mm256_set1_epi32(0x00ff_00ff);
                let outer = _mm256_add_epi16(_mm256_and_si256(left, mask), _mm256_and_si256(right, mask));
                let [left, right] = [left, right].map(|side| _mm256_srli_epi16::<8>(side));
                let green = _mm256_and_si256(_mm256_add_epi16(left, right), _mm256_set1_epi32(0xffff));
                let red = _mm256_and_si256(outer, _mm256_set1_epi32(0xffff));
                let order = _mm256_setr_epi32(0, 1, 4, 5, 2, 3, 6, 7);
                let mut out = [red, green, _mm256_srli_epi32::<16>(outer)];
                for colour in &mut out {
                    *colour = _mm256_permutevar8x32_epi32(*colour, order);
                }
                [_mm256_cvtepi32_ps(out[0]), _mm256_cvtepi32_ps(out[1]), _mm256_cvtepi32_ps(out[2])]
            }
        }
        #[inline(always)]
        fn put_colours(self, colours: [__m256; 3], to: &mut [[u8; 4]; 8]) {
            let mut whole = unsafe { [_mm256_setzero_si256(); 3] };
            for (whole, value) in whole.iter_mut().zip(colours) {
                unsafe {
                    let value = _mm256_min_ps(_mm256_max_ps(value, _mm256_setzero_ps()), _mm256_set1_ps(255.));
                    let down = _mm256_cvttps_epi32(value);
                    // A half goes up, and what is under it goes down, however close.
                    let over = _mm256_sub_ps(value, _mm256_cvtepi32_ps(down));
                    let up = _mm256_cmp_ps::<_CMP_GE_OQ>(over, _mm256_set1_ps(0.5));
                    *whole = _mm256_sub_epi32(down, _mm256_castps_si256(up));
                }
            }
            unsafe {
                let green = _mm256_slli_epi32::<8>(whole[1]);
                let blue = _mm256_slli_epi32::<16>(whole[2]);
                let opaque = _mm256_or_si256(whole[0], _mm256_set1_epi32(0xff << 24));
                let pixels = _mm256_or_si256(_mm256_or_si256(opaque, green), blue);
                _mm256_storeu_si256(to.as_mut_ptr().cast(), pixels);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Has [`super::run`] do without AVX2. Tests that run beside get the same results.
    pub static PLAIN: AtomicBool = AtomicBool::new(false);

    /// Runs `check` with and without AVX2.
    pub fn both_ways(mut check: impl FnMut()) {
        for plain in [false, true] {
            PLAIN.store(plain, Ordering::Relaxed);
            check();
        }
        PLAIN.store(false, Ordering::Relaxed);
    }
}
