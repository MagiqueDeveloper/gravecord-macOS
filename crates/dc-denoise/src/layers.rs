//! The layers DPDFNet is made of. Feature maps are frequency first, 64 channels beside each other, so every inner
//! loop runs over neighbouring values, eight at a time in `wide.rs`.
//!
//! `F` chooses fused multiply-add: only true inside the AVX2 build (`lib.rs`), where it is one instruction. The plain
//! loops with `F` are what `wide.rs` is tested against.

#[cfg(target_arch = "x86_64")]
use crate::wide;

/// Channels of every feature map.
pub const CH: usize = 64;

/// `a * b + c`.
#[inline(always)]
pub fn madd<const F: bool>(a: f32, b: f32, c: f32) -> f32 {
    if F { a.mul_add(b, c) } else { a * b + c }
}

/// Adds a strip of a matrix times `x` to `sum`: where nearly all of the network's time goes.
#[inline(always)]
fn add_product<const F: bool, const B: usize>(strip: &[[f32; B]], x: &[f32], sum: &mut [f32; B]) {
    #[cfg(target_arch = "x86_64")]
    if F {
        // SAFETY: `F` is only true inside the AVX2 and FMA build of the network, which `lib.rs` enters after asking
        // the processor for both.
        return unsafe { add_product_avx2(strip, x, sum) };
    }
    for (row, &value) in strip.iter().zip(x) {
        for (sum, &weight) in sum.iter_mut().zip(row) {
            *sum += weight * value;
        }
    }
}

/// [`add_product`] with every sum in a register of its own: the compiler, left to itself, writes them back to memory
/// after each input.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn add_product_avx2<const B: usize>(strip: &[[f32; B]], x: &[f32], sum: &mut [f32; B]) {
    use std::arch::x86_64::*;
    macro_rules! product {
        ($($n:literal $register:ident),*) => {{
            assert!(B == [$($n),*].len() * 8);
            // SAFETY: each read and write is eight values from `n * 8`, inside `sum` or a row of `B`.
            unsafe {
                $(let mut $register = _mm256_loadu_ps(sum.as_ptr().add($n * 8));)*
                for (row, value) in strip.iter().zip(x) {
                    let value = _mm256_set1_ps(*value);
                    $($register = _mm256_fmadd_ps(
                        _mm256_loadu_ps(row.as_ptr().add($n * 8)),
                        value,
                        $register,
                    );)*
                }
                $(_mm256_storeu_ps(sum.as_mut_ptr().add($n * 8), $register);)*
            }
        }};
    }
    match B {
        64 => product!(0 a, 1 b, 2 c, 3 d, 4 e, 5 f, 6 g, 7 h),
        32 => product!(0 a, 1 b, 2 c, 3 d),
        16 => product!(0 a, 1 b),
        _ => unreachable!(),
    }
}

/// Adds a strip of 16 outputs times each of `N` rows to their sums. Several rows at once read the weights only once.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
fn add_products_avx2<const B: usize, const N: usize>(
    strip: &[[f32; B]],
    x: &[&[f32]; N],
    sums: &mut [[f32; B]; N],
) {
    use std::arch::x86_64::*;
    assert!(B == 16 && x.iter().all(|x| x.len() == strip.len()));
    // SAFETY: each read and write is eight values from 0 or 8, inside a sum or a row of 16, or a value of a row of
    // `x`, which are as long as the strip.
    unsafe {
        let mut low = [_mm256_setzero_ps(); N];
        let mut high = low;
        for n in 0..N {
            low[n] = _mm256_loadu_ps(sums[n].as_ptr());
            high[n] = _mm256_loadu_ps(sums[n].as_ptr().add(8));
        }
        for (input, row) in strip.iter().enumerate() {
            let left = _mm256_loadu_ps(row.as_ptr());
            let right = _mm256_loadu_ps(row.as_ptr().add(8));
            for n in 0..N {
                let value = _mm256_set1_ps(*x[n].get_unchecked(input));
                low[n] = _mm256_fmadd_ps(left, value, low[n]);
                high[n] = _mm256_fmadd_ps(right, value, high[n]);
            }
        }
        for n in 0..N {
            _mm256_storeu_ps(sums[n].as_mut_ptr(), low[n]);
            _mm256_storeu_ps(sums[n].as_mut_ptr().add(8), high[n]);
        }
    }
}

/// The weights file: little-endian f16 values in the order the network reads them.
pub struct Reader<'a>(pub &'a [u8]);

impl Reader<'_> {
    pub fn f32s(&mut self, count: usize) -> Vec<f32> {
        let (now, rest) = self.0.split_at(count * 4);
        self.0 = rest;
        now.as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f32::from_le_bytes(*bytes))
            .collect()
    }

    pub fn take(&mut self, count: usize) -> Vec<f32> {
        let (now, rest) = self.0.split_at(count * 2);
        self.0 = rest;
        now.as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| half(u16::from_le_bytes(*bytes)))
            .collect()
    }
}

/// An f16's bits as an f32. The file holds no infinities.
fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exponent = i32::from(bits >> 10 & 0x1f);
    let fraction = f32::from(bits & 0x3ff);
    if exponent == 0 {
        sign * fraction * 2f32.powi(-24)
    } else {
        sign * (1024.0 + fraction) * 2f32.powi(exponent - 25)
    }
}

/// `y = W x + b`, the matrix in strips of `B` outputs, each strip input by input.
pub struct Linear<const B: usize> {
    inputs: usize,
    outputs: usize,
    weights: Vec<[f32; B]>,
    bias: Vec<[f32; B]>,
}

impl<const B: usize> Linear<B> {
    /// From a matrix stored input by input.
    fn new(inputs: usize, outputs: usize, matrix: &[f32], bias: &[f32]) -> Self {
        assert_eq!(matrix.len(), inputs * outputs);
        let strips = outputs.div_ceil(B);
        let mut weights = vec![[0.0; B]; strips * inputs];
        for (input, row) in matrix.chunks_exact(outputs).enumerate() {
            for (strip, part) in row.chunks(B).enumerate() {
                weights[strip * inputs + input][..part.len()].copy_from_slice(part);
            }
        }
        let mut padded = vec![[0.0; B]; strips];
        for (strip, part) in bias.chunks(B).enumerate() {
            padded[strip][..part.len()].copy_from_slice(part);
        }
        Self {
            inputs,
            outputs,
            weights,
            bias: padded,
        }
    }

    pub fn read(r: &mut Reader, inputs: usize, outputs: usize) -> Self {
        let matrix = r.take(inputs * outputs);
        let bias = r.take(outputs);
        Self::new(inputs, outputs, &matrix, &bias)
    }

    pub fn read_unbiased(r: &mut Reader, inputs: usize, outputs: usize) -> Self {
        let matrix = r.take(inputs * outputs);
        Self::new(inputs, outputs, &matrix, &[])
    }

    #[inline(always)]
    pub fn apply<const F: bool>(&self, x: &[f32], y: &mut [f32]) {
        assert!(x.len() == self.inputs && y.len() == self.outputs);
        for ((strip, bias), out) in self
            .weights
            .chunks_exact(self.inputs)
            .zip(&self.bias)
            .zip(y.chunks_mut(B))
        {
            let mut sum = *bias;
            add_product::<F, B>(strip, x, &mut sum);
            out.copy_from_slice(&sum[..out.len()]);
        }
    }

    /// The layer over every row of a feature map.
    #[inline(always)]
    pub fn map<const F: bool>(&self, x: &[f32], y: &mut [f32]) {
        #[cfg(target_arch = "x86_64")]
        let (x, y) = if F && B == 16 {
            let (x, y) = self.map_together::<6>(x, y);
            self.map_together::<4>(x, y)
        } else {
            (x, y)
        };
        for (x, y) in x
            .chunks_exact(self.inputs)
            .zip(y.chunks_exact_mut(self.outputs))
        {
            self.apply::<F>(x, y);
        }
    }

    /// The layer over `N` rows at a time. Returns the rows that are left.
    #[cfg(target_arch = "x86_64")]
    #[inline(always)]
    fn map_together<'a, 'b, const N: usize>(
        &self,
        x: &'a [f32],
        y: &'b mut [f32],
    ) -> (&'a [f32], &'b mut [f32]) {
        let mut rows = x.chunks_exact(N * self.inputs);
        let mut outs = y.chunks_exact_mut(N * self.outputs);
        for (x, y) in rows.by_ref().zip(outs.by_ref()) {
            let x: [&[f32]; N] = std::array::from_fn(|n| &x[n * self.inputs..][..self.inputs]);
            for (at, (strip, bias)) in self
                .weights
                .chunks_exact(self.inputs)
                .zip(&self.bias)
                .enumerate()
            {
                let mut sums = [*bias; N];
                // SAFETY: `map` only comes here inside the AVX2 and FMA build of the network.
                unsafe { add_products_avx2(strip, &x, &mut sums) };
                for (sum, y) in sums.iter().zip(y.chunks_exact_mut(self.outputs)) {
                    let out = &mut y[at * B..];
                    let count = out.len().min(B);
                    out[..count].copy_from_slice(&sum[..count]);
                }
            }
        }
        (rows.remainder(), outs.into_remainder())
    }
}

/// A linear layer cut in groups: each group of inputs makes its own group of outputs.
pub struct Grouped {
    groups: Vec<Linear<16>>,
}

impl Grouped {
    pub fn read(r: &mut Reader, groups: usize, inputs: usize, outputs: usize) -> Self {
        let matrices = r.take(groups * inputs * outputs);
        let bias = r.take(groups * outputs);
        Self {
            groups: matrices
                .chunks_exact(inputs * outputs)
                .zip(bias.chunks_exact(outputs))
                .map(|(matrix, bias)| Linear::new(inputs, outputs, matrix, bias))
                .collect(),
        }
    }

    #[inline(always)]
    pub fn apply<const F: bool>(&self, x: &[f32], y: &mut [f32]) {
        let (inputs, outputs) = (self.groups[0].inputs, self.groups[0].outputs);
        for ((group, x), y) in self
            .groups
            .iter()
            .zip(x.chunks_exact(inputs))
            .zip(y.chunks_exact_mut(outputs))
        {
            group.apply::<F>(x, y);
        }
    }
}

/// A convolution over three neighbouring frequencies, each channel by itself.
pub struct Depthwise([[f32; CH]; 3]);

impl Depthwise {
    pub fn read(r: &mut Reader) -> Self {
        Self(std::array::from_fn(|_| row(&r.take(CH))))
    }

    /// Writes one row of `y` in every `every`, starting at `first`, from one row of `x` in every `stride`.
    #[inline(always)]
    pub fn apply<const F: bool>(
        &self,
        x: &[f32],
        y: &mut [f32],
        stride: usize,
        first: usize,
        every: usize,
    ) {
        let x = x.as_chunks::<CH>().0;
        let y = y.as_chunks_mut::<CH>().0;
        let silence = [0.0; CH];
        for (n, out) in y.iter_mut().skip(first).step_by(every).enumerate() {
            let at = n * stride;
            let before = if at == 0 { &silence } else { &x[at - 1] };
            let here = &x[at];
            let after = x.get(at + 1).unwrap_or(&silence);
            #[cfg(target_arch = "x86_64")]
            if F {
                // SAFETY: `F` is only true inside the AVX2 and FMA build of the network.
                unsafe { wide::convolve(&self.0, [before, here, after], out) };
                continue;
            }
            convolve::<F>(&self.0, [before, here, after], out);
        }
    }
}

#[inline(always)]
fn convolve<const F: bool>(kernel: &[[f32; CH]; 3], rows: [&[f32; CH]; 3], out: &mut [f32; CH]) {
    for c in 0..CH {
        let sum = kernel[0][c] * rows[0][c];
        let sum = madd::<F>(kernel[1][c], rows[1][c], sum);
        out[c] = madd::<F>(kernel[2][c], rows[2][c], sum);
    }
}

/// The sum over the channels of a convolution of three rows.
#[inline(always)]
pub fn convolve_all<const F: bool>(kernel: &[[f32; CH]; 3], rows: [&[f32; CH]; 3]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    if F {
        // SAFETY: `F` is only true inside the AVX2 and FMA build of the network.
        return unsafe { wide::convolve_all(kernel, rows) };
    }
    convolve_all_plain(kernel, rows)
}

#[inline(always)]
fn convolve_all_plain(kernel: &[[f32; CH]; 3], rows: [&[f32; CH]; 3]) -> f32 {
    lanes(&std::array::from_fn(|c| {
        kernel[0][c] * rows[0][c] + kernel[1][c] * rows[1][c] + kernel[2][c] * rows[2][c]
    }))
}

/// The skip connections' layer: a gain and a bias per channel, then ReLU, added to what comes from below.
pub struct Skip {
    gain: [f32; CH],
    bias: [f32; CH],
}

impl Skip {
    pub fn read(r: &mut Reader) -> Self {
        Self {
            gain: row(&r.take(CH)),
            bias: row(&r.take(CH)),
        }
    }

    #[inline(always)]
    pub fn add<const F: bool>(&self, x: &[f32], y: &mut [f32]) {
        for (x, y) in x
            .as_chunks::<CH>()
            .0
            .iter()
            .zip(y.as_chunks_mut::<CH>().0)
        {
            #[cfg(target_arch = "x86_64")]
            if F {
                // SAFETY: `F` is only true inside the AVX2 and FMA build of the network.
                unsafe { wide::skip(&self.gain, &self.bias, x, y) };
                continue;
            }
            self.add_row::<F>(x, y);
        }
    }

    #[inline(always)]
    fn add_row<const F: bool>(&self, x: &[f32; CH], y: &mut [f32; CH]) {
        for c in 0..CH {
            y[c] += madd::<F>(self.gain[c], x[c], self.bias[c]).max(0.0);
        }
    }
}

fn row(values: &[f32]) -> [f32; CH] {
    std::array::from_fn(|c| values[c])
}

#[inline(always)]
pub fn relu<const F: bool>(x: &mut [f32]) {
    #[cfg(target_arch = "x86_64")]
    if F {
        // SAFETY: `F` is only true inside the AVX2 and FMA build of the network.
        return unsafe { wide::relu(x) };
    }
    relu_plain(x);
}

#[inline(always)]
fn relu_plain(x: &mut [f32]) {
    for x in x {
        *x = x.max(0.0);
    }
}

/// tanh as a ratio of polynomials (Eigen's `ptanh`), within 1e-6 of the real one.
#[inline(always)]
pub fn tanh<const F: bool>(x: f32) -> f32 {
    // Unlike `clamp`, this turns a NaN into a number: one bad sample cannot stay in the network's memory.
    #[allow(clippy::manual_clamp)]
    let x = x.max(-7.905_311).min(7.905_311);
    let s = x * x;
    let p = madd::<F>(s, -2.760_768_5e-16, 2.000_188e-13);
    let p = madd::<F>(s, p, -8.604_672e-11);
    let p = madd::<F>(s, p, 5.122_297e-8);
    let p = madd::<F>(s, p, 1.485_722_4e-5);
    let p = madd::<F>(s, p, 6.372_619_3e-4);
    let p = madd::<F>(s, p, 4.893_524_6e-3);
    let q = madd::<F>(s, 1.198_258_4e-6, 1.185_347_1e-4);
    let q = madd::<F>(s, q, 2.268_434_6e-3);
    let q = madd::<F>(s, q, 4.893_525e-3);
    x * p / q
}

#[inline(always)]
pub fn sigmoid<const F: bool>(x: f32) -> f32 {
    madd::<F>(0.5, tanh::<F>(0.5 * x), 0.5)
}

/// A gated recurrent layer of `H` values with the reset after the matrix product. Its matrices make the reset, the
/// update and the new values in one go (`3 * H` outputs).
pub struct Gru<const H: usize> {
    input: Linear<64>,
    hidden: Linear<64>,
}

impl<const H: usize> Gru<H> {
    /// The cell form: each matrix with its bias.
    pub fn read_cell(r: &mut Reader) -> Self {
        Self {
            input: Linear::read(r, H, 3 * H),
            hidden: Linear::read(r, H, 3 * H),
        }
    }

    /// The sequence form: both matrices, then both biases.
    pub fn read_sequence(r: &mut Reader) -> Self {
        let (input, hidden) = (r.take(3 * H * H), r.take(3 * H * H));
        let (input_bias, hidden_bias) = (r.take(3 * H), r.take(3 * H));
        Self {
            input: Linear::new(H, 3 * H, &input, &input_bias),
            hidden: Linear::new(H, 3 * H, &hidden, &hidden_bias),
        }
    }

    #[inline(always)]
    pub fn step<const F: bool>(&self, x: &[f32], state: &mut [f32], scratch: &mut [f32]) {
        let (from_input, rest) = scratch.split_at_mut(3 * H);
        let from_state = &mut rest[..3 * H];
        self.input.apply::<F>(x, from_input);
        self.hidden.apply::<F>(state, from_state);
        // As arrays, so the loop has no bounds to check.
        let [reset, update, new] = from_input.as_chunks::<H>().0 else {
            return;
        };
        let [state_reset, state_update, state_new] = from_state.as_chunks::<H>().0 else {
            return;
        };
        let [state] = state.as_chunks_mut::<H>().0 else {
            return;
        };
        let (input, hidden) = ([reset, update, new], [state_reset, state_update, state_new]);
        #[cfg(target_arch = "x86_64")]
        if F {
            // SAFETY: `F` is only true inside the AVX2 and FMA build of the network.
            return unsafe { wide::gates(input, hidden, state) };
        }
        gates::<F, H>(input, hidden, state);
    }
}

#[inline(always)]
fn gates<const F: bool, const H: usize>(
    [reset, update, new]: [&[f32; H]; 3],
    [state_reset, state_update, state_new]: [&[f32; H]; 3],
    state: &mut [f32; H],
) {
    for i in 0..H {
        let reset = sigmoid::<F>(reset[i] + state_reset[i]);
        let update = sigmoid::<F>(update[i] + state_update[i]);
        let new = tanh::<F>(madd::<F>(reset, state_new[i], new[i]));
        state[i] = madd::<F>(update, state[i] - new, new);
    }
}

/// The scratch space [`Gru::step`] needs for the widest layer.
pub const GRU_SCRATCH: usize = 6 * 256;

/// Layer normalization over a row of channels.
struct Norm {
    gain: [f32; CH],
    bias: [f32; CH],
}

impl Norm {
    fn read(r: &mut Reader) -> Self {
        Self {
            gain: row(&r.take(CH)),
            bias: row(&r.take(CH)),
        }
    }

    #[inline(always)]
    fn add<const F: bool>(&self, x: &[f32; CH], y: &mut [f32; CH]) {
        #[cfg(target_arch = "x86_64")]
        if F {
            // SAFETY: `F` is only true inside the AVX2 and FMA build of the network.
            return unsafe { wide::normalize(&self.gain, &self.bias, x, y) };
        }
        self.add_plain::<F>(x, y);
    }

    #[inline(always)]
    fn add_plain<const F: bool>(&self, x: &[f32; CH], y: &mut [f32; CH]) {
        let mean = lanes(x) / CH as f32;
        let centred: [f32; CH] = std::array::from_fn(|c| x[c] - mean);
        let squares: [f32; CH] = std::array::from_fn(|c| centred[c] * centred[c]);
        let scale = 1.0 / (lanes(&squares) / CH as f32 + 1e-5).sqrt();
        for c in 0..CH {
            y[c] += madd::<F>(centred[c] * scale, self.gain[c], self.bias[c]);
        }
    }
}

/// The sum of a row, eight running sums at a time.
#[inline(always)]
pub fn lanes(x: &[f32; CH]) -> f32 {
    let mut sums = [0.0f32; 8];
    for part in x.as_chunks::<8>().0 {
        for (sum, value) in sums.iter_mut().zip(part) {
            *sum += value;
        }
    }
    sums.iter().sum()
}

/// A dual-path block: a two-way recurrent layer across the frequencies of this hop, then one per frequency across
/// time, each added to what went in.
pub struct DualPath {
    forward: Gru<CH>,
    backward: Gru<CH>,
    across: Linear<64>,
    across_norm: Norm,
    time: Gru<CH>,
    along: Linear<64>,
    along_norm: Norm,
}

impl DualPath {
    pub fn read(r: &mut Reader) -> Self {
        Self {
            forward: Gru::read_sequence(r),
            backward: Gru::read_sequence(r),
            across: Linear::read(r, 2 * CH, CH),
            across_norm: Norm::read(r),
            time: Gru::read_cell(r),
            along: Linear::read(r, CH, CH),
            along_norm: Norm::read(r),
        }
    }

    #[inline(always)]
    pub fn apply<const F: bool>(
        &self,
        x: &mut [f32],
        state: &mut [f32],
        both: &mut [f32],
        scratch: &mut [f32],
    ) {
        let rows = x.as_chunks_mut::<CH>().0;
        let both = &mut both.as_chunks_mut::<{ 2 * CH }>().0[..rows.len()];
        let mut hidden = [0.0; CH];
        for (row, both) in rows.iter().zip(both.iter_mut()) {
            self.forward.step::<F>(row, &mut hidden, scratch);
            both[..CH].copy_from_slice(&hidden);
        }
        hidden = [0.0; CH];
        for (row, both) in rows.iter().zip(both.iter_mut()).rev() {
            self.backward.step::<F>(row, &mut hidden, scratch);
            both[CH..].copy_from_slice(&hidden);
        }
        let states = state.as_chunks_mut::<CH>().0;
        let mut out = [0.0; CH];
        for ((row, both), state) in rows.iter_mut().zip(both).zip(states) {
            self.across.apply::<F>(both, &mut out);
            self.across_norm.add::<F>(&out, row);
            self.time.step::<F>(row, state, scratch);
            self.along.apply::<F>(state, &mut out);
            self.along_norm.add::<F>(&out, row);
        }
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    /// Every loop of `wide.rs` against the plain one with fused multiply-adds, bit by bit, over sounds a network
    /// makes, zeros of both signs, tiny and huge values, infinities and NaNs.
    #[test]
    fn eight_at_once_makes_the_same_bits() {
        if !(is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma")) {
            return;
        }
        let mut seed: u64 = std::env::var("WIDE_SEED").ok().and_then(|seed| seed.parse().ok()).unwrap_or(9);
        // Which NaN it is does not matter.
        let bits = |x: &[f32]| -> Vec<u32> {
            x.iter().map(|x| if x.is_nan() { f32::NAN.to_bits() } else { x.to_bits() }).collect()
        };
        for round in 0..600 {
            let mut random = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                let odd = [0.0, -0.0, f32::INFINITY, f32::NEG_INFINITY, f32::NAN, 1e-42, f32::MAX, 7.905_311];
                match round % 3 {
                    0 => f32::from_bits((seed >> 20) as u32),
                    1 if seed.is_multiple_of(40) => odd[(seed >> 9) as usize % odd.len()],
                    _ => ((seed >> 40) as f32 / (1 << 23) as f32 - 1.0) * [0.1, 3.0, 30.0][(seed >> 5) as usize % 3],
                }
            };
            let mut some = || -> [f32; CH] { std::array::from_fn(|_| random()) };
            let kernel = [some(), some(), some()];
            let (a, b, c, d, e, f, start) = (some(), some(), some(), some(), some(), some(), some());
            // SAFETY: the processor has AVX2 and FMA.
            unsafe {
                let (mut wide, mut plain) = (start, start);
                wide::gates([&a, &b, &c], [&d, &e, &f], &mut wide);
                gates::<true, CH>([&a, &b, &c], [&d, &e, &f], &mut plain);
                assert_eq!(bits(&wide), bits(&plain), "gates");
                wide::convolve(&kernel, [&a, &b, &c], &mut wide);
                convolve::<true>(&kernel, [&a, &b, &c], &mut plain);
                assert_eq!(bits(&wide), bits(&plain), "convolve");
                let (wide_sum, plain_sum) =
                    (wide::convolve_all(&kernel, [&a, &b, &c]), convolve_all_plain(&kernel, [&a, &b, &c]));
                assert_eq!(bits(&[wide_sum]), bits(&[plain_sum]), "convolve_all");
                let (mut wide, mut plain) = (start, start);
                wide::skip(&a, &b, &c, &mut wide);
                Skip { gain: a, bias: b }.add_row::<true>(&c, &mut plain);
                assert_eq!(bits(&wide), bits(&plain), "skip");
                wide::normalize(&a, &b, &c, &mut wide);
                Norm { gain: a, bias: b }.add_plain::<true>(&c, &mut plain);
                assert_eq!(bits(&wide), bits(&plain), "normalize");
                let length = round % (CH + 1);
                wide::relu(&mut wide[..length]);
                relu_plain(&mut plain[..length]);
                // Either zero is the larger of the two.
                assert_eq!(wide.map(|x| bits(&[x + 0.0])), plain.map(|x| bits(&[x + 0.0])), "relu");
            }
        }
    }
}
