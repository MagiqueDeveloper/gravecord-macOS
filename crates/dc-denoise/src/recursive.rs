//! The two matrix steps of a recursive least squares filter over complex values (`dereverb.rs` of `dc-voice`, a crate
//! without unsafe code). The matrix is kept column by column, so that every step works on neighbouring values.

use realfft::num_complex::Complex32;

/// The matrix times `x`. Each result adds its products in the order of the columns.
pub fn project<const N: usize>(
    columns: &[[Complex32; N]; N],
    x: &[Complex32; N],
) -> [Complex32; N] {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2.
        return unsafe { avx2::project(columns, x) };
    }
    project_plain(columns, x)
}

/// Every cell less `gain[row]` times the conjugate of `projected[column]`, divided by `forget`.
pub fn update<const N: usize>(
    columns: &mut [[Complex32; N]; N],
    gain: &[Complex32; N],
    projected: &[Complex32; N],
    forget: f32,
) {
    #[cfg(target_arch = "x86_64")]
    if is_x86_feature_detected!("avx2") {
        // SAFETY: the processor has AVX2.
        return unsafe { avx2::update(columns, gain, projected, forget) };
    }
    update_plain(columns, gain, projected, forget);
}

fn project_plain<const N: usize>(
    columns: &[[Complex32; N]; N],
    x: &[Complex32; N],
) -> [Complex32; N] {
    let mut out = [Complex32::ZERO; N];
    for (column, x) in columns.iter().zip(x) {
        for (out, cell) in out.iter_mut().zip(column) {
            *out += cell * x;
        }
    }
    out
}

fn update_plain<const N: usize>(
    columns: &mut [[Complex32; N]; N],
    gain: &[Complex32; N],
    projected: &[Complex32; N],
    forget: f32,
) {
    for (column, projected) in columns.iter_mut().zip(projected) {
        for (cell, gain) in column.iter_mut().zip(gain) {
            *cell = (*cell - gain * projected.conj()) / forget;
        }
    }
}

/// Four complex values at once, each product and sum rounded as the plain loops round them.
#[cfg(target_arch = "x86_64")]
mod avx2 {
    use realfft::num_complex::Complex32;
    use std::arch::x86_64::*;

    #[inline]
    #[target_feature(enable = "avx2")]
    fn load(x: &[Complex32; 4]) -> __m256 {
        // SAFETY: a `Complex32` is two `f32` beside each other (`repr(C)`), so four are the eight that are read.
        unsafe { _mm256_loadu_ps(x.as_ptr().cast()) }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn store(x: &mut [Complex32; 4], values: __m256) {
        // SAFETY: as in `load`, and `x` is borrowed to be written.
        unsafe { _mm256_storeu_ps(x.as_mut_ptr().cast(), values) };
    }

    /// Four values times one: `re * re - im * im` beside `im * re + re * im`.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn times(four: __m256, one: Complex32) -> __m256 {
        _mm256_addsub_ps(
            _mm256_mul_ps(four, _mm256_set1_ps(one.re)),
            _mm256_mul_ps(_mm256_permute_ps::<0b10_11_00_01>(four), _mm256_set1_ps(one.im)),
        )
    }

    #[target_feature(enable = "avx2")]
    pub fn project<const N: usize>(
        columns: &[[Complex32; N]; N],
        x: &[Complex32; N],
    ) -> [Complex32; N] {
        const { assert!(N.is_multiple_of(4)) };
        let mut out = [Complex32::ZERO; N];
        // Eight results stay in registers while all columns go by.
        let (parts, rest) = out.as_chunks_mut::<8>();
        for (at, part) in parts.iter_mut().enumerate() {
            let (mut low, mut high) = (_mm256_setzero_ps(), _mm256_setzero_ps());
            for (column, x) in columns.iter().zip(x) {
                let cells = &column.as_chunks::<8>().0[at].as_chunks::<4>().0;
                low = _mm256_add_ps(low, times(load(&cells[0]), *x));
                high = _mm256_add_ps(high, times(load(&cells[1]), *x));
            }
            let [first, second] = part.as_chunks_mut::<4>().0 else {
                unreachable!()
            };
            store(first, low);
            store(second, high);
        }
        for part in rest.as_chunks_mut::<4>().0 {
            let mut sum = _mm256_setzero_ps();
            for (column, x) in columns.iter().zip(x) {
                let cells = &column.as_chunks::<4>().0[N / 4 - 1];
                sum = _mm256_add_ps(sum, times(load(cells), *x));
            }
            store(part, sum);
        }
        out
    }

    #[target_feature(enable = "avx2")]
    pub fn update<const N: usize>(
        columns: &mut [[Complex32; N]; N],
        gain: &[Complex32; N],
        projected: &[Complex32; N],
        forget: f32,
    ) {
        const { assert!(N.is_multiple_of(4)) };
        let gain = gain.as_chunks::<4>().0;
        let forget = _mm256_set1_ps(forget);
        for (column, projected) in columns.iter_mut().zip(projected) {
            let projected = projected.conj();
            for (cells, gain) in column.as_chunks_mut::<4>().0.iter_mut().zip(gain) {
                let less = _mm256_sub_ps(load(cells), times(load(gain), projected));
                store(cells, _mm256_div_ps(less, forget));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(x: &[Complex32]) -> Vec<(u32, u32)> {
        // Which NaN it is does not matter.
        let one = |x: f32| if x.is_nan() { f32::NAN.to_bits() } else { x.to_bits() };
        x.iter().map(|x| (one(x.re), one(x.im))).collect()
    }

    fn judge<const N: usize>(random: &mut impl FnMut() -> f32) {
        let mut some = || std::array::from_fn::<_, N, _>(|_| Complex32::new(random(), random()));
        let (x, gain) = (some(), some());
        let mut columns: Box<[[Complex32; N]; N]> = Box::new(std::array::from_fn(|_| some()));
        assert_eq!(bits(&project(&columns, &x)), bits(&project_plain(&columns, &x)));
        // The rows added one after the other, as the filter was first written.
        let by_row: [Complex32; N] =
            std::array::from_fn(|row| (0..N).map(|column| columns[column][row] * x[column]).sum());
        assert_eq!(bits(&project(&columns, &x)), bits(&by_row));
        let mut plain = columns.clone();
        update(&mut columns, &gain, &x, 0.995);
        update_plain(&mut plain, &gain, &x, 0.995);
        assert_eq!(bits(columns.as_flattened()), bits(plain.as_flattened()));
    }

    #[test]
    fn four_at_once_makes_the_same_bits() {
        let mut seed: u64 = std::env::var("RLS_SEED").ok().and_then(|seed| seed.parse().ok()).unwrap_or(11);
        for round in 0..300 {
            let mut random = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                match round % 3 {
                    // Any bits at all, with the infinities and NaNs among them.
                    0 => f32::from_bits((seed >> 20) as u32),
                    1 if seed % 7 < 3 => [0.0, -0.0, f32::INFINITY, f32::NAN, 1e-42, f32::MAX, -1.0][(seed >> 9) as usize % 7],
                    _ => (seed >> 40) as f32 / (1 << 23) as f32 - 1.0,
                }
            };
            judge::<40>(&mut random);
            judge::<4>(&mut random);
            judge::<12>(&mut random);
        }
    }
}
