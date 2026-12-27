//! The network's element by element loops on eight values at once, for AVX2 and FMA. Each makes the very values the
//! plain loop beside its caller makes with fused multiply-adds: the same steps in the same order. They are written
//! out because the release build leaves such loops one value at a time.

use crate::layers::CH;
use std::arch::x86_64::*;

/// A row of channels in eights.
const EIGHTS: usize = CH / 8;

#[inline]
#[target_feature(enable = "avx2,fma")]
fn load(x: &[f32; 8]) -> __m256 {
    // SAFETY: reads the eight values of `x`.
    unsafe { _mm256_loadu_ps(x.as_ptr()) }
}

#[inline]
#[target_feature(enable = "avx2,fma")]
fn store(x: &mut [f32; 8], values: __m256) {
    // SAFETY: writes the eight values of `x`.
    unsafe { _mm256_storeu_ps(x.as_mut_ptr(), values) };
}

/// The eights of a row whose length is a multiple of eight.
#[inline(always)]
fn eights<const N: usize>(x: &[f32; N]) -> &[[f32; 8]] {
    const { assert!(N.is_multiple_of(8)) };
    x.as_chunks().0
}

#[inline(always)]
fn eights_mut<const N: usize>(x: &mut [f32; N]) -> &mut [[f32; 8]] {
    const { assert!(N.is_multiple_of(8)) };
    x.as_chunks_mut().0
}

/// [`crate::layers::tanh`].
#[inline]
#[target_feature(enable = "avx2,fma")]
fn tanh(x: __m256) -> __m256 {
    let set = _mm256_set1_ps;
    // The second operand is what a NaN becomes.
    let x = _mm256_max_ps(x, set(-7.905_311));
    let x = _mm256_min_ps(x, set(7.905_311));
    let s = _mm256_mul_ps(x, x);
    let p = _mm256_fmadd_ps(s, set(-2.760_768_5e-16), set(2.000_188e-13));
    let p = _mm256_fmadd_ps(s, p, set(-8.604_672e-11));
    let p = _mm256_fmadd_ps(s, p, set(5.122_297e-8));
    let p = _mm256_fmadd_ps(s, p, set(1.485_722_4e-5));
    let p = _mm256_fmadd_ps(s, p, set(6.372_619_3e-4));
    let p = _mm256_fmadd_ps(s, p, set(4.893_524_6e-3));
    let q = _mm256_fmadd_ps(s, set(1.198_258_4e-6), set(1.185_347_1e-4));
    let q = _mm256_fmadd_ps(s, q, set(2.268_434_6e-3));
    let q = _mm256_fmadd_ps(s, q, set(4.893_525e-3));
    _mm256_div_ps(_mm256_mul_ps(x, p), q)
}

/// [`crate::layers::sigmoid`].
#[inline]
#[target_feature(enable = "avx2,fma")]
fn sigmoid(x: __m256) -> __m256 {
    let half = _mm256_set1_ps(0.5);
    _mm256_fmadd_ps(half, tanh(_mm256_mul_ps(half, x)), half)
}

/// The gates of a recurrent layer: `input` and `hidden` hold what its two matrices made for the reset, the update and
/// the new values.
#[target_feature(enable = "avx2,fma")]
pub fn gates<const H: usize>(input: [&[f32; H]; 3], hidden: [&[f32; H]; 3], state: &mut [f32; H]) {
    let [reset, update, new] = input.map(eights);
    let [state_reset, state_update, state_new] = hidden.map(eights);
    for (i, state) in eights_mut(state).iter_mut().enumerate() {
        let reset = sigmoid(_mm256_add_ps(load(&reset[i]), load(&state_reset[i])));
        let update = sigmoid(_mm256_add_ps(load(&update[i]), load(&state_update[i])));
        let new = tanh(_mm256_fmadd_ps(reset, load(&state_new[i]), load(&new[i])));
        let kept = _mm256_sub_ps(load(state), new);
        store(state, _mm256_fmadd_ps(update, kept, new));
    }
}

/// A channel by channel convolution of three rows.
#[target_feature(enable = "avx2,fma")]
pub fn convolve(kernel: &[[f32; CH]; 3], rows: [&[f32; CH]; 3], out: &mut [f32; CH]) {
    let [k0, k1, k2] = kernel.each_ref().map(eights);
    let [before, here, after] = rows.map(eights);
    for (i, out) in eights_mut(out).iter_mut().enumerate() {
        let sum = _mm256_mul_ps(load(&k0[i]), load(&before[i]));
        let sum = _mm256_fmadd_ps(load(&k1[i]), load(&here[i]), sum);
        store(out, _mm256_fmadd_ps(load(&k2[i]), load(&after[i]), sum));
    }
}

/// The sum over the channels of a convolution of three rows, its products rounded one by one.
#[target_feature(enable = "avx2,fma")]
pub fn convolve_all(kernel: &[[f32; CH]; 3], rows: [&[f32; CH]; 3]) -> f32 {
    let [k0, k1, k2] = kernel.each_ref().map(eights);
    let [before, here, after] = rows.map(eights);
    let mut sums = _mm256_setzero_ps();
    for i in 0..EIGHTS {
        let term = _mm256_add_ps(
            _mm256_mul_ps(load(&k0[i]), load(&before[i])),
            _mm256_mul_ps(load(&k1[i]), load(&here[i])),
        );
        let term = _mm256_add_ps(term, _mm256_mul_ps(load(&k2[i]), load(&after[i])));
        sums = _mm256_add_ps(sums, term);
    }
    total(sums)
}

/// `y += max(gain * x + bias, 0)`.
#[target_feature(enable = "avx2,fma")]
pub fn skip(gain: &[f32; CH], bias: &[f32; CH], x: &[f32; CH], y: &mut [f32; CH]) {
    let (gain, bias, x) = (eights(gain), eights(bias), eights(x));
    for (i, y) in eights_mut(y).iter_mut().enumerate() {
        let value = _mm256_fmadd_ps(load(&gain[i]), load(&x[i]), load(&bias[i]));
        store(y, _mm256_add_ps(load(y), _mm256_max_ps(value, _mm256_setzero_ps())));
    }
}

#[target_feature(enable = "avx2,fma")]
pub fn relu(x: &mut [f32]) {
    let (parts, rest) = x.as_chunks_mut();
    for part in parts {
        store(part, _mm256_max_ps(load(part), _mm256_setzero_ps()));
    }
    for x in rest {
        *x = x.max(0.0);
    }
}

/// `x` moved to a mean of zero and scaled to a spread of one, times `gain`, plus `bias`, added to `y`.
#[target_feature(enable = "avx2,fma")]
pub fn normalize(gain: &[f32; CH], bias: &[f32; CH], x: &[f32; CH], y: &mut [f32; CH]) {
    let (gain, bias, x) = (eights(gain), eights(bias), eights(x));
    let mut sums = _mm256_setzero_ps();
    for x in x {
        sums = _mm256_add_ps(sums, load(x));
    }
    let mean = _mm256_set1_ps(total(sums) / CH as f32);
    let mut squares = _mm256_setzero_ps();
    for x in x {
        let centred = _mm256_sub_ps(load(x), mean);
        squares = _mm256_add_ps(squares, _mm256_mul_ps(centred, centred));
    }
    let scale = _mm256_set1_ps(1.0 / (total(squares) / CH as f32 + 1e-5).sqrt());
    for (i, y) in eights_mut(y).iter_mut().enumerate() {
        let scaled = _mm256_mul_ps(_mm256_sub_ps(load(&x[i]), mean), scale);
        let value = _mm256_fmadd_ps(scaled, load(&gain[i]), load(&bias[i]));
        store(y, _mm256_add_ps(load(y), value));
    }
}

/// The eight sums of [`crate::layers::lanes`] as one, first to last.
#[inline]
#[target_feature(enable = "avx2,fma")]
fn total(sums: __m256) -> f32 {
    let mut each = [0.0; 8];
    store(&mut each, sums);
    each.iter().sum()
}
