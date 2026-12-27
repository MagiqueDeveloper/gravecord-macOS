//! The inner loops of scaling and colour conversion with AVX2. They are written out because the compiler makes no use
//! of such instructions in a build whose last crate is compiled for size. Each gives exactly what the plain loop beside
//! its caller gives, which is also what runs on processors without AVX2.
#![allow(unsafe_code)]

use std::arch::x86_64::*;

/// Proof that the processor has AVX2.
#[derive(Clone, Copy)]
pub(crate) struct Avx2(());

impl Avx2 {
    pub fn new() -> Option<Self> {
        is_x86_feature_detected!("avx2").then_some(Self(()))
    }

    /// `total[i]` is the sum of `rows[_][i] * weight`, over `weights.len()` rows of `line` bytes that follow each other
    /// in `rows`.
    pub fn add_rows(self, total: &mut [f32], rows: &[u8], weights: &[f32]) {
        let line = total.len();
        assert_eq!(rows.len(), line * weights.len());
        // SAFETY: `self` shows that there is AVX2.
        unsafe { add_rows(total, rows, weights) }
        let done = line & !15;
        for (at, total) in total.iter_mut().enumerate().skip(done) {
            *total = weights
                .iter()
                .enumerate()
                .fold(0., |sum, (row, weight)| sum + f32::from(rows[row * line + at]) * weight);
        }
    }

    /// Each pixel of `out` is the sum of the pixels of `line` from its first one on, by its weights, rounded.
    pub fn add_columns(
        self,
        out: &mut [[u8; 4]],
        line: &[[f32; 4]],
        columns: &[(usize, usize, usize)],
        weights: &[f32],
    ) {
        // SAFETY: as above.
        unsafe { add_columns(out, line, columns, weights) }
    }

    /// Blends two rows of Cb and Cr pairs 3:1. Returns how many pairs are done.
    pub fn blend_pairs(self, cb: &mut [i16], cr: &mut [i16], near: &[u8], far: &[u8]) -> usize {
        // SAFETY: as above.
        unsafe { blend_pairs(cb, cr, near, far) }
    }

    /// Blends two rows of one plane 3:1. Returns how many samples are done.
    pub fn blend_plane(self, out: &mut [i16], near: &[u8], far: &[u8]) -> usize {
        // SAFETY: as above.
        unsafe { blend_plane(out, near, far) }
    }

    /// Two values for each sample of `line` between its first and its last. Returns how many samples are done.
    pub fn across(self, line: &[i16], wide: &mut [i16], centred: bool) -> usize {
        // SAFETY: as above.
        unsafe { across(line, wide, centred) }
    }

    /// Colours of a row: `matrix` is black, luma, Cr in red, Cb in blue, Cb in green, Cr in green. Returns how many
    /// pixels are done.
    pub fn colours(self, out: &mut [u8], luma: &[u8], cb: &[i16], cr: &[i16], matrix: [i32; 6]) -> usize {
        // SAFETY: as above.
        unsafe { colours(out, luma, cb, cr, matrix) }
    }

    /// `kept[i]` is `(sum of rows[_][i] * weight + 8) / 16 - 32768`, over the rows of `kept.len()` bytes that follow
    /// each other in `rows`. Returns how many are done.
    pub fn average_rows(self, kept: &mut [i16], rows: &[u8], weights: &[i16]) -> usize {
        assert_eq!(rows.len(), kept.len() * weights.len());
        // SAFETY: as above.
        unsafe { average_rows(kept, rows, weights) }
    }

    /// One pixel of [`average_rows`]' result from the pixels of `kept` by pairs of weights.
    pub fn average_columns(
        self,
        out: &mut [[u8; 4]],
        kept: &[i16],
        columns: &[(usize, usize, usize)],
        pairs: &[[i16; 2]],
    ) {
        // SAFETY: as above.
        unsafe { average_columns(out, kept, columns, pairs) }
    }

    /// Each pixel of `out` is a sum of two pixels of `line`, given by their places and weights in 256ths.
    pub fn scale_across(self, out: &mut [[u16; 4]], line: &[[u8; 4]], pairs: &[(usize, usize, u16, u16)]) {
        // SAFETY: as above.
        unsafe { scale_across(out, line, pairs) }
    }

    /// Blends two rows by weights in 256ths, rounded. Returns how many pixels are done.
    pub fn blend_rows(self, out: &mut [[u8; 4]], near: &[[u16; 4]], far: &[[u16; 4]], weights: [u32; 2]) -> usize {
        // SAFETY: as above.
        unsafe { blend_rows(out, near, far, weights) }
    }

    /// Adds `row` times `weight`. Returns how many pixels are done.
    pub fn add_row(self, sums: &mut [[u32; 4]], row: &[[u16; 4]], weight: u32) -> usize {
        // SAFETY: as above.
        unsafe { add_row(sums, row, weight) }
    }

    /// The upper halves of `sums`, rounded. Returns how many pixels are done.
    pub fn round_sums(self, out: &mut [[u8; 4]], sums: &[[u32; 4]]) -> usize {
        // SAFETY: as above.
        unsafe { round_sums(out, sums) }
    }

    /// Luma of pixels by the weights of their first three bytes. Returns how many are done.
    pub fn luma(self, out: &mut [u8], row: &[[u8; 4]], weights: [i32; 3]) -> usize {
        // SAFETY: as above.
        unsafe { luma(out, row, weights) }
    }

    /// U and V of the averages of two by two pixels, by the weights of their first three bytes. Returns how many pairs
    /// are done.
    pub fn chroma(self, out: &mut [u8], top: &[[u8; 4]], bottom: &[[u8; 4]], u: [i32; 3], v: [i32; 3]) -> usize {
        // SAFETY: as above.
        unsafe { chroma(out, top, bottom, u, v) }
    }

    /// `sums[i] += row[i]`. Returns how many are done.
    pub fn add_bytes(self, sums: &mut [u32], row: &[u8]) -> usize {
        // SAFETY: as above.
        unsafe { add_bytes(sums, row) }
    }

    /// Adds the first of each two bytes to `first` and the second to `second`. Returns how many pairs are done.
    pub fn add_pairs(self, first: &mut [u32], second: &mut [u32], row: &[u8]) -> usize {
        // SAFETY: as above.
        unsafe { add_pairs(first, second, row) }
    }

    /// Makes each number the sum of those before it. Returns how many are done, and their sum.
    pub fn sums_before(self, numbers: &mut [u32]) -> (usize, u32) {
        // SAFETY: as above.
        unsafe { sums_before(numbers) }
    }

    /// Multiplies the colours of RGBA pixels by their alpha. Returns whether one of them was not opaque.
    pub fn premultiply(self, pixels: &mut [[u8; 32]]) -> bool {
        // SAFETY: as above.
        unsafe { premultiply(pixels) }
    }

    /// Divides the colours of RGBA pixels by their alpha, unless that is 0.
    pub fn straighten(self, pixels: &mut [[u8; 32]]) {
        // SAFETY: as above.
        unsafe { straighten(pixels) }
    }

    /// `(sums[to] - sums[from]) / (count * rows)`, rounded down. The differences are less than 2^23. Returns how many
    /// are done.
    pub fn means(self, out: &mut [i32], sums: &[u32], [from, to]: [&[u32]; 2], count: &[f32], rows: f32) -> usize {
        // SAFETY: as above.
        unsafe { means(out, sums, from, to, count, rows) }
    }

    /// BT.601 limited range to opaque colours, in 8.8 fixed point. Returns how many pixels are done.
    pub fn limited_colours(self, out: &mut [[u8; 4]], luma: &[i32], cb: &[i32], cr: &[i32], blue_first: bool) -> usize {
        // SAFETY: as above.
        unsafe { limited_colours(out, luma, cb, cr, blue_first) }
    }
}

#[inline]
#[target_feature(enable = "avx2")]
fn load(samples: &[i16; 16]) -> __m256i {
    // SAFETY: the reference is good for reading 32 bytes, and this load needs no alignment.
    unsafe { _mm256_loadu_si256(samples.as_ptr().cast()) }
}

#[inline]
#[target_feature(enable = "avx2")]
fn store(samples: &mut [i16; 16], value: __m256i) {
    // SAFETY: the reference is good for writing 32 bytes, and this store needs no alignment.
    unsafe { _mm256_storeu_si256(samples.as_mut_ptr().cast(), value) }
}

/// Sixteen bytes as sixteen numbers.
#[inline]
#[target_feature(enable = "avx2")]
fn widen(bytes: &[u8; 16]) -> __m256i {
    // SAFETY: the reference is good for reading 16 bytes, and this load needs no alignment.
    _mm256_cvtepu8_epi16(unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) })
}

/// The first and the second of two numbers, over and over.
#[inline]
#[target_feature(enable = "avx2")]
fn pairs_of(first: i32, second: i32) -> __m256i {
    _mm256_set1_epi32(second << 16 | first & 0xffff)
}

#[target_feature(enable = "avx2")]
fn add_rows(total: &mut [f32], rows: &[u8], weights: &[f32]) {
    let line = total.len();
    for (block, total) in total.as_chunks_mut::<16>().0.iter_mut().enumerate() {
        let mut low = _mm256_setzero_ps();
        let mut high = _mm256_setzero_ps();
        for (row, weight) in weights.iter().enumerate() {
            let Some(bytes) = rows[row * line + block * 16..].first_chunk::<16>() else { return };
            // SAFETY: the reference is good for reading 16 bytes, and this load needs no alignment.
            let bytes = unsafe { _mm_loadu_si128(bytes.as_ptr().cast()) };
            let weight = _mm256_set1_ps(*weight);
            let first = _mm256_cvtepi32_ps(_mm256_cvtepu8_epi32(bytes));
            let second = _mm256_cvtepi32_ps(_mm256_cvtepu8_epi32(_mm_srli_si128::<8>(bytes)));
            low = _mm256_add_ps(low, _mm256_mul_ps(first, weight));
            high = _mm256_add_ps(high, _mm256_mul_ps(second, weight));
        }
        // SAFETY: the array has sixteen numbers, and these stores need no alignment.
        unsafe {
            _mm256_storeu_ps(total.as_mut_ptr(), low);
            _mm256_storeu_ps(total.as_mut_ptr().add(8), high);
        }
    }
}

#[target_feature(enable = "avx2")]
fn add_columns(out: &mut [[u8; 4]], line: &[[f32; 4]], columns: &[(usize, usize, usize)], weights: &[f32]) {
    let half = _mm_set1_ps(0.5);
    for (out, (first, start, end)) in out.iter_mut().zip(columns) {
        let mut sum = _mm_setzero_ps();
        for (pixel, weight) in line[*first..].iter().zip(&weights[*start..*end]) {
            // SAFETY: the reference is good for reading four numbers, and this load needs no alignment.
            let pixel = unsafe { _mm_loadu_ps(pixel.as_ptr()) };
            sum = _mm_add_ps(sum, _mm_mul_ps(pixel, _mm_set1_ps(*weight)));
        }
        let sum = _mm_min_ps(_mm_max_ps(sum, _mm_setzero_ps()), _mm_set1_ps(255.));
        let whole = _mm_cvttps_epi32(sum);
        let up = _mm_cmpge_ps(_mm_sub_ps(sum, _mm_cvtepi32_ps(whole)), half);
        let whole = _mm_sub_epi32(whole, _mm_castps_si128(up));
        *out = pack(whole);
    }
}

/// Four numbers as bytes.
#[inline]
#[target_feature(enable = "avx2")]
fn pack(four: __m128i) -> [u8; 4] {
    let words = _mm_packs_epi32(four, four);
    _mm_cvtsi128_si32(_mm_packus_epi16(words, words)).to_le_bytes()
}

#[target_feature(enable = "avx2")]
fn blend_pairs(cb: &mut [i16], cr: &mut [i16], near: &[u8], far: &[u8]) -> usize {
    let mut done = 0;
    let rows = near.as_chunks::<32>().0.iter().zip(far.as_chunks::<32>().0);
    let out = cb.as_chunks_mut::<16>().0.iter_mut().zip(cr.as_chunks_mut::<16>().0);
    for ((cb, cr), (near, far)) in out.zip(rows) {
        // SAFETY: the references are good for reading 32 bytes, and these loads need no alignment.
        let [near, far] = [near, far].map(|row| unsafe { _mm256_loadu_si256(row.as_ptr().cast()) });
        let low = _mm256_set1_epi16(255);
        let blend = |near: __m256i, far: __m256i| {
            _mm256_add_epi16(_mm256_add_epi16(near, _mm256_add_epi16(near, near)), far)
        };
        store(cb, blend(_mm256_and_si256(near, low), _mm256_and_si256(far, low)));
        store(cr, blend(_mm256_srli_epi16::<8>(near), _mm256_srli_epi16::<8>(far)));
        done += 16;
    }
    done
}

#[target_feature(enable = "avx2")]
fn blend_plane(out: &mut [i16], near: &[u8], far: &[u8]) -> usize {
    let mut done = 0;
    let rows = near.as_chunks::<16>().0.iter().zip(far.as_chunks::<16>().0);
    for (out, (near, far)) in out.as_chunks_mut::<16>().0.iter_mut().zip(rows) {
        let near = widen(near);
        store(out, _mm256_add_epi16(_mm256_add_epi16(near, _mm256_add_epi16(near, near)), widen(far)));
        done += 16;
    }
    done
}

#[target_feature(enable = "avx2")]
fn across(line: &[i16], wide: &mut [i16], centred: bool) -> usize {
    let mut done = 0;
    let centre = _mm256_set1_epi16(2048);
    for pair in wide.as_chunks_mut::<32>().0 {
        let Some([before, here, next]) = line.get(done..done + 18).map(|near| {
            [0, 1, 2].map(|at| near[at..].first_chunk::<16>().map_or(_mm256_setzero_si256(), |samples| load(samples)))
        }) else {
            break;
        };
        let twice = _mm256_add_epi16(here, here);
        let (even, odd) = if centred {
            let thrice = _mm256_sub_epi16(_mm256_add_epi16(twice, here), centre);
            (_mm256_add_epi16(thrice, before), _mm256_add_epi16(thrice, next))
        } else {
            let less = _mm256_sub_epi16(twice, centre);
            (_mm256_add_epi16(less, twice), _mm256_add_epi16(less, _mm256_add_epi16(next, next)))
        };
        let (low, high) = (_mm256_unpacklo_epi16(even, odd), _mm256_unpackhi_epi16(even, odd));
        let ([first, second], _) = pair.as_chunks_mut::<16>() else { break };
        store(first, _mm256_permute2x128_si256::<0x20>(low, high));
        store(second, _mm256_permute2x128_si256::<0x31>(low, high));
        done += 16;
    }
    done
}

#[target_feature(enable = "avx2")]
fn colours(out: &mut [u8], luma: &[u8], cb: &[i16], cr: &[i16], matrix: [i32; 6]) -> usize {
    let [black, scale, red, blue, green_cb, green_cr] = matrix;
    // A factor that does not fit 16 bits goes in as two halves of it, each times the same sample.
    let halves = |factor: i32| pairs_of(factor / 2, factor - factor / 2);
    let (scale, red, blue) = (pairs_of(scale, 1 << 13), halves(red), halves(blue));
    let green = pairs_of(green_cb, green_cr);
    let (black, one) = (_mm256_set1_epi16(black as i16), _mm256_set1_epi16(1));
    let (none, most) = (_mm256_setzero_si256(), _mm256_set1_epi16(255));
    let alpha = _mm256_slli_epi16::<8>(most);
    let part = |a: __m256i, b: __m256i, factors: __m256i| {
        [_mm256_unpacklo_epi16(a, b), _mm256_unpackhi_epi16(a, b)]
            .map(|both| _mm256_srai_epi32::<4>(_mm256_madd_epi16(both, factors)))
    };
    let channel = |[low, high]: [__m256i; 2]| {
        let both = _mm256_packs_epi32(_mm256_srai_epi32::<14>(low), _mm256_srai_epi32::<14>(high));
        _mm256_min_epi16(_mm256_max_epi16(both, none), most)
    };
    let mut done = 0;
    let samples = luma.as_chunks::<16>().0.iter().zip(cb.as_chunks::<16>().0).zip(cr.as_chunks::<16>().0);
    for (out, ((luma, cb), cr)) in out.as_chunks_mut::<64>().0.iter_mut().zip(samples) {
        let (cb, cr) = (load(cb), load(cr));
        let luma = _mm256_sub_epi16(widen(luma), black);
        let low = _mm256_madd_epi16(_mm256_unpacklo_epi16(luma, one), scale);
        let high = _mm256_madd_epi16(_mm256_unpackhi_epi16(luma, one), scale);
        let more = |[a, b]: [__m256i; 2]| [_mm256_add_epi32(low, a), _mm256_add_epi32(high, b)];
        let less = |[a, b]: [__m256i; 2]| [_mm256_sub_epi32(low, a), _mm256_sub_epi32(high, b)];
        let red = channel(more(part(cr, cr, red)));
        let green = channel(less(part(cb, cr, green)));
        let blue = channel(more(part(cb, cb, blue)));
        let blue_green = _mm256_or_si256(blue, _mm256_slli_epi16::<8>(green));
        let red_alpha = _mm256_or_si256(red, alpha);
        let low = _mm256_unpacklo_epi16(blue_green, red_alpha);
        let high = _mm256_unpackhi_epi16(blue_green, red_alpha);
        // SAFETY: the array has 64 bytes, and these stores need no alignment.
        unsafe {
            _mm256_storeu_si256(out.as_mut_ptr().cast(), _mm256_permute2x128_si256::<0x20>(low, high));
            _mm256_storeu_si256(out.as_mut_ptr().add(32).cast(), _mm256_permute2x128_si256::<0x31>(low, high));
        }
        done += 16;
    }
    done
}

#[target_feature(enable = "avx2")]
fn average_rows(kept: &mut [i16], rows: &[u8], weights: &[i16]) -> usize {
    let line = kept.len();
    let mut done = 0;
    // Half a sixteenth, and what is taken off so that it fits 16 bits.
    let round = _mm256_set1_epi32(8 - (32768 << 4));
    let (pairs, last) = weights.as_chunks::<2>();
    for kept in kept.as_chunks_mut::<16>().0 {
        let row = |row: usize| {
            rows[row * line + done..].first_chunk::<16>().map_or(_mm256_setzero_si256(), |bytes| widen(bytes))
        };
        let (mut low, mut high) = (round, round);
        let mut add = |a: __m256i, b: __m256i, factors: __m256i| {
            low = _mm256_add_epi32(low, _mm256_madd_epi16(_mm256_unpacklo_epi16(a, b), factors));
            high = _mm256_add_epi32(high, _mm256_madd_epi16(_mm256_unpackhi_epi16(a, b), factors));
        };
        for (at, [a, b]) in pairs.iter().enumerate() {
            add(row(at * 2), row(at * 2 + 1), pairs_of(i32::from(*a), i32::from(*b)));
        }
        if let [weight] = last {
            add(row(pairs.len() * 2), _mm256_setzero_si256(), pairs_of(i32::from(*weight), 0));
        }
        store(kept, _mm256_packs_epi32(_mm256_srai_epi32::<4>(low), _mm256_srai_epi32::<4>(high)));
        done += 16;
    }
    done
}

#[target_feature(enable = "avx2")]
fn average_columns(out: &mut [[u8; 4]], kept: &[i16], columns: &[(usize, usize, usize)], pairs: &[[i16; 2]]) {
    // Half of the last place, and what `average_rows` took off, times the sum of the weights, 4096.
    let start = _mm_set1_epi32((32768 << 12) + (1 << 19));
    for (out, (first, from, to)) in out.iter_mut().zip(columns) {
        let mut sum = start;
        for (pixels, [a, b]) in kept[*first..].as_chunks::<8>().0.iter().zip(&pairs[*from..*to]) {
            // SAFETY: the reference is good for reading 16 bytes, and this load needs no alignment.
            let pixels = unsafe { _mm_loadu_si128(pixels.as_ptr().cast()) };
            let both = _mm_unpacklo_epi16(pixels, _mm_srli_si128::<8>(pixels));
            let factors = _mm_set1_epi32(i32::from(*b) << 16 | i32::from(*a) & 0xffff);
            sum = _mm_add_epi32(sum, _mm_madd_epi16(both, factors));
        }
        *out = pack(_mm_srai_epi32::<20>(sum));
    }
}

#[target_feature(enable = "avx2")]
fn scale_across(out: &mut [[u16; 4]], line: &[[u8; 4]], pairs: &[(usize, usize, u16, u16)]) {
    for (out, (first, second, first_weight, second_weight)) in out.iter_mut().zip(pairs) {
        let [near, far] = [first, second].map(|at| i32::from_le_bytes(line[*at]));
        let both = _mm_cvtepu8_epi16(_mm_set_epi32(0, 0, far, near));
        let weights = [first_weight, second_weight].map(|weight| _mm_set1_epi16(*weight as i16));
        let parts = _mm_mullo_epi16(both, _mm_unpacklo_epi64(weights[0], weights[1]));
        let sum = _mm_add_epi16(parts, _mm_unpackhi_epi64(parts, parts));
        // SAFETY: the reference is good for writing eight bytes, and this store needs no alignment.
        unsafe { _mm_storel_epi64(out.as_mut_ptr().cast(), sum) }
    }
}

/// The upper halves of 32-bit sums, in the order that unpacking two halves of a register leaves them in, as bytes.
#[inline]
#[target_feature(enable = "avx2")]
fn round(low: __m256i, high: __m256i) -> __m256i {
    let half = _mm256_set1_epi32(32_768);
    let [low, high] = [low, high].map(|sum| _mm256_srli_epi32::<16>(_mm256_add_epi32(sum, half)));
    _mm256_packus_epi32(low, high)
}

#[target_feature(enable = "avx2")]
fn blend_rows(out: &mut [[u8; 4]], near: &[[u16; 4]], far: &[[u16; 4]], weights: [u32; 2]) -> usize {
    let [near_weight, far_weight] = weights.map(|weight| _mm256_set1_epi16(weight as i16));
    let mut done = 0;
    let rows = near.as_flattened().as_chunks::<16>().0.iter().zip(far.as_flattened().as_chunks::<16>().0);
    for (out, (near, far)) in out.as_flattened_mut().as_chunks_mut::<16>().0.iter_mut().zip(rows) {
        // SAFETY: the references are good for reading 32 bytes, and these loads need no alignment.
        let [near, far] = [near, far].map(|row| unsafe { _mm256_loadu_si256(row.as_ptr().cast()) });
        let times = |row: __m256i, weight: __m256i| {
            let (low, high) = (_mm256_mullo_epi16(row, weight), _mm256_mulhi_epu16(row, weight));
            [_mm256_unpacklo_epi16(low, high), _mm256_unpackhi_epi16(low, high)]
        };
        let (near, far) = (times(near, near_weight), times(far, far_weight));
        let words = round(_mm256_add_epi32(near[0], far[0]), _mm256_add_epi32(near[1], far[1]));
        let bytes = _mm_packus_epi16(_mm256_castsi256_si128(words), _mm256_extracti128_si256::<1>(words));
        // SAFETY: the reference is good for writing 16 bytes, and this store needs no alignment.
        unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), bytes) }
        done += 4;
    }
    done
}

#[target_feature(enable = "avx2")]
fn add_row(sums: &mut [[u32; 4]], row: &[[u16; 4]], weight: u32) -> usize {
    let weight = _mm256_set1_epi32(weight as i32);
    let mut done = 0;
    for (sums, pixels) in sums.as_chunks_mut::<2>().0.iter_mut().zip(row.as_chunks::<2>().0) {
        // SAFETY: the references are good for 16 and for 32 bytes, and nothing here needs alignment.
        unsafe {
            let pixels = _mm256_cvtepu16_epi32(_mm_loadu_si128(pixels.as_ptr().cast()));
            let before = _mm256_loadu_si256(sums.as_ptr().cast());
            let after = _mm256_add_epi32(before, _mm256_mullo_epi32(pixels, weight));
            _mm256_storeu_si256(sums.as_mut_ptr().cast(), after);
        }
        done += 2;
    }
    done
}

#[target_feature(enable = "avx2")]
fn round_sums(out: &mut [[u8; 4]], sums: &[[u32; 4]]) -> usize {
    let mut done = 0;
    for (out, sums) in out.as_flattened_mut().as_chunks_mut::<16>().0.iter_mut().zip(sums.as_chunks::<4>().0) {
        let (first, second) = sums.split_at(2);
        // SAFETY: both halves are good for reading 32 bytes, and these loads need no alignment.
        let [first, second] = [first, second].map(|half| unsafe { _mm256_loadu_si256(half.as_ptr().cast()) });
        let words = _mm256_permute4x64_epi64::<0b11_01_10_00>(round(first, second));
        let bytes = _mm_packus_epi16(_mm256_castsi256_si128(words), _mm256_extracti128_si256::<1>(words));
        // SAFETY: the reference is good for writing 16 bytes, and this store needs no alignment.
        unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), bytes) }
        done += 4;
    }
    done
}

/// The first and third bytes of eight pixels as pairs of numbers, and the second ones.
#[inline]
#[target_feature(enable = "avx2")]
fn colours_of(pixels: &[[u8; 4]; 8]) -> [__m256i; 2] {
    // SAFETY: the reference is good for reading 32 bytes, and this load needs no alignment.
    let pixels = unsafe { _mm256_loadu_si256(pixels.as_ptr().cast()) };
    let outer = _mm256_and_si256(pixels, _mm256_set1_epi32(0x00ff_00ff));
    [outer, _mm256_and_si256(_mm256_srli_epi32::<8>(pixels), _mm256_set1_epi32(0xff))]
}

#[target_feature(enable = "avx2")]
fn luma(out: &mut [u8], row: &[[u8; 4]], [first, second, third]: [i32; 3]) -> usize {
    let (outer, middle) = (pairs_of(first, third), pairs_of(second, 0));
    // A half, and the 16 that black is.
    let more = _mm256_set1_epi32(128 + (16 << 8));
    let eight = |pixels: &[[u8; 4]; 8]| {
        let [a, b] = colours_of(pixels);
        let sum = _mm256_add_epi32(_mm256_madd_epi16(a, outer), _mm256_madd_epi16(b, middle));
        _mm256_srli_epi32::<8>(_mm256_add_epi32(sum, more))
    };
    let mut done = 0;
    for (out, pixels) in out.as_chunks_mut::<32>().0.iter_mut().zip(row.as_chunks::<32>().0) {
        let ([a, b, c, d], _) = pixels.as_chunks::<8>() else { break };
        let (low, high) = (_mm256_packs_epi32(eight(a), eight(b)), _mm256_packs_epi32(eight(c), eight(d)));
        let order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
        let bytes = _mm256_permutevar8x32_epi32(_mm256_packus_epi16(low, high), order);
        // SAFETY: the reference is good for writing 32 bytes, and this store needs no alignment.
        unsafe { _mm256_storeu_si256(out.as_mut_ptr().cast(), bytes) }
        done += 32;
    }
    done
}

#[target_feature(enable = "avx2")]
fn chroma(out: &mut [u8], top: &[[u8; 4]], bottom: &[[u8; 4]], u: [i32; 3], v: [i32; 3]) -> usize {
    let weights = [u, v].map(|[first, second, third]| [pairs_of(first, third), pairs_of(second, 0)]);
    let (two, half) = (_mm256_set1_epi16(2), _mm256_set1_epi32(128 + (128 << 8)));
    // Sums of two by two pixels, in every other number.
    let sums = |top: &[[u8; 4]; 8], bottom: &[[u8; 4]; 8]| {
        let (top, bottom) = (colours_of(top), colours_of(bottom));
        [0, 1].map(|at| {
            let both = _mm256_add_epi16(top[at], bottom[at]);
            _mm256_add_epi16(both, _mm256_srli_epi64::<32>(both))
        })
    };
    let mut done = 0;
    let rows = top.as_chunks::<16>().0.iter().zip(bottom.as_chunks::<16>().0);
    for (out, (top, bottom)) in out.as_chunks_mut::<16>().0.iter_mut().zip(rows) {
        let (([a, b], _), ([c, d], _)) = (top.as_chunks::<8>(), bottom.as_chunks::<8>()) else { break };
        let (left, right) = (sums(a, c), sums(b, d));
        let average = [0, 1].map(|at| {
            let (left, right) = (_mm256_castsi256_ps(left[at]), _mm256_castsi256_ps(right[at]));
            let sum = _mm256_castps_si256(_mm256_shuffle_ps::<0b10_00_10_00>(left, right));
            _mm256_srli_epi16::<2>(_mm256_add_epi16(sum, two))
        });
        let [u, v] = weights.map(|[outer, middle]| {
            let sum = _mm256_add_epi32(_mm256_madd_epi16(average[0], outer), _mm256_madd_epi16(average[1], middle));
            _mm256_srai_epi32::<8>(_mm256_add_epi32(sum, half))
        });
        let words = _mm256_blend_epi16::<0b1010_1010>(u, _mm256_slli_epi32::<16>(v));
        let words = _mm256_permute4x64_epi64::<0b11_01_10_00>(words);
        let bytes = _mm_packus_epi16(_mm256_castsi256_si128(words), _mm256_extracti128_si256::<1>(words));
        // SAFETY: the reference is good for writing 16 bytes, and this store needs no alignment.
        unsafe { _mm_storeu_si128(out.as_mut_ptr().cast(), bytes) }
        done += 8;
    }
    done
}

#[target_feature(enable = "avx2")]
fn add_bytes(sums: &mut [u32], row: &[u8]) -> usize {
    let mut done = 0;
    for (sums, row) in sums.as_chunks_mut::<16>().0.iter_mut().zip(row.as_chunks::<16>().0) {
        // SAFETY: 16 bytes are read, and 64 bytes read and written, unaligned.
        unsafe {
            let row = _mm_loadu_si128(row.as_ptr().cast());
            let [low, high] = [sums.as_mut_ptr().cast::<__m256i>(), sums.as_mut_ptr().add(8).cast::<__m256i>()];
            let more = _mm256_cvtepu8_epi32(_mm_unpackhi_epi64(row, row));
            _mm256_storeu_si256(low, _mm256_add_epi32(_mm256_loadu_si256(low), _mm256_cvtepu8_epi32(row)));
            _mm256_storeu_si256(high, _mm256_add_epi32(_mm256_loadu_si256(high), more));
        }
        done += 16;
    }
    done
}

#[target_feature(enable = "avx2")]
fn add_pairs(first: &mut [u32], second: &mut [u32], row: &[u8]) -> usize {
    let low = _mm256_set1_epi32(0xff);
    let sums = first.as_chunks_mut::<8>().0.iter_mut().zip(second.as_chunks_mut::<8>().0);
    let mut done = 0;
    for ((first, second), row) in sums.zip(row.as_chunks::<16>().0) {
        // SAFETY: 16 bytes are read, and twice 32 bytes read and written, unaligned.
        unsafe {
            let pairs = _mm256_cvtepu16_epi32(_mm_loadu_si128(row.as_ptr().cast()));
            let [first, second] = [first, second].map(|sums| sums.as_mut_ptr().cast::<__m256i>());
            let sum = _mm256_add_epi32(_mm256_loadu_si256(first), _mm256_and_si256(pairs, low));
            _mm256_storeu_si256(first, sum);
            let sum = _mm256_add_epi32(_mm256_loadu_si256(second), _mm256_srli_epi32::<8>(pairs));
            _mm256_storeu_si256(second, sum);
        }
        done += 8;
    }
    done
}

#[target_feature(enable = "avx2")]
fn sums_before(numbers: &mut [u32]) -> (usize, u32) {
    let mut before = _mm256_setzero_si256();
    let last = _mm256_set1_epi32(7);
    let mut done = 0;
    for eight in numbers.as_chunks_mut::<8>().0 {
        // SAFETY: 32 bytes are read and written, unaligned.
        let own = unsafe { _mm256_loadu_si256(eight.as_ptr().cast()) };
        let sums = _mm256_add_epi32(own, _mm256_slli_si256::<4>(own));
        let sums = _mm256_add_epi32(sums, _mm256_slli_si256::<8>(sums));
        // The upper half still lacks the sum of the lower one.
        let half = _mm256_shuffle_epi32::<0xff>(sums);
        let sums = _mm256_add_epi32(sums, _mm256_permute2x128_si256::<0x08>(half, half));
        let sums = _mm256_add_epi32(sums, before);
        before = _mm256_permutevar8x32_epi32(sums, last);
        // SAFETY: as above.
        unsafe { _mm256_storeu_si256(eight.as_mut_ptr().cast(), _mm256_sub_epi32(sums, own)) }
        done += 8;
    }
    (done, _mm256_cvtsi256_si32(before) as u32)
}

#[target_feature(enable = "avx2")]
fn premultiply(pixels: &mut [[u8; 32]]) -> bool {
    let none = _mm256_setzero_si256();
    let alphas = _mm256_set1_epi32(0xff << 24);
    // The alpha of each of two pixels for its colours, and 255 for itself.
    let spread = _mm_setr_epi8(6, -1, 6, -1, 6, -1, -1, -1, 14, -1, 14, -1, 14, -1, -1, -1);
    let spread = _mm256_broadcastsi128_si256(spread);
    let own = _mm256_set1_epi64x(0xff << 48);
    let (half, rest) = (_mm256_set1_epi16(127), _mm256_set1_epi16(128));
    let mut clear = false;
    for eight in pixels {
        // SAFETY: 32 bytes are read and written, unaligned.
        let old = unsafe { _mm256_loadu_si256(eight.as_ptr().cast()) };
        if _mm256_testc_si256(old, alphas) != 0 {
            continue;
        }
        clear = true;
        let (low, high) = (_mm256_unpacklo_epi8(old, none), _mm256_unpackhi_epi8(old, none));
        let low = _mm256_mullo_epi16(low, _mm256_or_si256(_mm256_shuffle_epi8(low, spread), own));
        let high = _mm256_mullo_epi16(high, _mm256_or_si256(_mm256_shuffle_epi8(high, spread), own));
        // (x + 127) / 255 for every product of two bytes is (x + 128 + (x + 127) / 256) / 256.
        let low_part = _mm256_srli_epi16::<8>(_mm256_add_epi16(low, half));
        let high_part = _mm256_srli_epi16::<8>(_mm256_add_epi16(high, half));
        let low = _mm256_srli_epi16::<8>(_mm256_add_epi16(_mm256_add_epi16(low, rest), low_part));
        let high = _mm256_srli_epi16::<8>(_mm256_add_epi16(_mm256_add_epi16(high, rest), high_part));
        // SAFETY: as above.
        unsafe { _mm256_storeu_si256(eight.as_mut_ptr().cast(), _mm256_packus_epi16(low, high)) }
    }
    clear
}

#[target_feature(enable = "avx2")]
fn straighten(pixels: &mut [[u8; 32]]) {
    let alphas = _mm256_set1_epi32(0xff << 24);
    let most = _mm256_set1_epi32(255);
    for eight in pixels {
        // SAFETY: 32 bytes are read and written, unaligned.
        let old = unsafe { _mm256_loadu_si256(eight.as_ptr().cast()) };
        if _mm256_testc_si256(old, alphas) != 0 {
            continue;
        }
        let alpha = _mm256_srli_epi32::<24>(old);
        let half = _mm256_srli_epi32::<1>(alpha);
        let by = _mm256_cvtepi32_ps(alpha);
        let red = divide(_mm256_and_si256(old, most), half, by);
        let green = divide(_mm256_and_si256(_mm256_srli_epi32::<8>(old), most), half, by);
        let blue = divide(_mm256_and_si256(_mm256_srli_epi32::<16>(old), most), half, by);
        let red_green = _mm256_or_si256(red, _mm256_slli_epi32::<8>(green));
        let blue_alpha = _mm256_or_si256(_mm256_slli_epi32::<16>(blue), _mm256_and_si256(old, alphas));
        let new = _mm256_or_si256(red_green, blue_alpha);
        let unseen = _mm256_cmpeq_epi32(alpha, _mm256_setzero_si256());
        // SAFETY: as above.
        unsafe { _mm256_storeu_si256(eight.as_mut_ptr().cast(), _mm256_blendv_epi8(new, old, unseen)) }
    }
}

/// `(colour * 255 + half) / by`, rounded down, at most 255. A quotient below that never rounds up to a whole number.
#[inline]
#[target_feature(enable = "avx2")]
fn divide(colour: __m256i, half: __m256i, by: __m256) -> __m256i {
    let product = _mm256_sub_epi32(_mm256_slli_epi32::<8>(colour), colour);
    let quotient = _mm256_div_ps(_mm256_cvtepi32_ps(_mm256_add_epi32(product, half)), by);
    _mm256_min_epi32(_mm256_cvttps_epi32(quotient), _mm256_set1_epi32(255))
}

#[target_feature(enable = "avx2")]
fn means(out: &mut [i32], sums: &[u32], from: &[u32], to: &[u32], count: &[f32], rows: f32) -> usize {
    let rows = _mm256_set1_ps(rows);
    // Places are read as signed.
    let last = _mm256_set1_epi32(sums.len().min(i32::MAX as usize) as i32 - 1);
    let mut done = 0;
    let places = from.as_chunks::<8>().0.iter().zip(to.as_chunks::<8>().0).zip(count.as_chunks::<8>().0);
    for (out, ((from, to), count)) in out.as_chunks_mut::<8>().0.iter_mut().zip(places) {
        // SAFETY: the arrays have 32 bytes, these loads and stores need no alignment, and each place that is looked up
        // is inside `sums`.
        unsafe {
            let from = _mm256_loadu_si256(from.as_ptr().cast());
            let to = _mm256_loadu_si256(to.as_ptr().cast());
            let most = _mm256_max_epu32(from, to);
            let inside = _mm256_cmpeq_epi32(_mm256_max_epu32(most, last), last);
            assert!(!sums.is_empty() && _mm256_movemask_epi8(inside) == -1);
            let start = _mm256_i32gather_epi32::<4>(sums.as_ptr().cast(), from);
            let end = _mm256_i32gather_epi32::<4>(sums.as_ptr().cast(), to);
            let sum = _mm256_cvtepi32_ps(_mm256_sub_epi32(end, start));
            let count = _mm256_mul_ps(_mm256_loadu_ps(count.as_ptr()), rows);
            _mm256_storeu_si256(out.as_mut_ptr().cast(), _mm256_cvttps_epi32(_mm256_div_ps(sum, count)));
        }
        done += 8;
    }
    done
}

#[target_feature(enable = "avx2")]
fn limited_colours(out: &mut [[u8; 4]], luma: &[i32], cb: &[i32], cr: &[i32], blue_first: bool) -> usize {
    // Every sample fits 16 bits, so the lower half of each lane times a factor is the product.
    let [scale, red, green_cb, green_cr, blue] = [298, 409, 100, 208, 516].map(|factor| _mm256_set1_epi32(factor));
    let start = _mm256_set1_epi32(128 - 16 * 298);
    let middle = _mm256_set1_epi32(128);
    let (none, most) = (_mm256_setzero_si256(), _mm256_set1_epi32(255));
    let opaque = _mm256_set1_epi32(0xff << 24);
    let mut done = 0;
    let samples = luma.as_chunks::<8>().0.iter().zip(cb.as_chunks::<8>().0).zip(cr.as_chunks::<8>().0);
    for (out, ((luma, cb), cr)) in out.as_chunks_mut::<8>().0.iter_mut().zip(samples) {
        // SAFETY: the arrays have 32 bytes, and these loads need no alignment.
        let [luma, cb, cr] = unsafe {
            [
                _mm256_loadu_si256(luma.as_ptr().cast()),
                _mm256_loadu_si256(cb.as_ptr().cast()),
                _mm256_loadu_si256(cr.as_ptr().cast()),
            ]
        };
        let (cb, cr) = (_mm256_sub_epi32(cb, middle), _mm256_sub_epi32(cr, middle));
        let luma = _mm256_add_epi32(_mm256_madd_epi16(luma, scale), start);
        let less = _mm256_add_epi32(_mm256_madd_epi16(cb, green_cb), _mm256_madd_epi16(cr, green_cr));
        let red = _mm256_srai_epi32::<8>(_mm256_add_epi32(luma, _mm256_madd_epi16(cr, red)));
        let green = _mm256_srai_epi32::<8>(_mm256_sub_epi32(luma, less));
        let blue = _mm256_srai_epi32::<8>(_mm256_add_epi32(luma, _mm256_madd_epi16(cb, blue)));
        let red = _mm256_min_epi32(_mm256_max_epi32(red, none), most);
        let green = _mm256_min_epi32(_mm256_max_epi32(green, none), most);
        let blue = _mm256_min_epi32(_mm256_max_epi32(blue, none), most);
        let (first, third) = if blue_first { (blue, red) } else { (red, blue) };
        let colours = _mm256_or_si256(_mm256_or_si256(first, _mm256_slli_epi32::<8>(green)), opaque);
        // SAFETY: as above, for a store.
        unsafe {
            let pixels = _mm256_or_si256(colours, _mm256_slli_epi32::<16>(third));
            _mm256_storeu_si256(out.as_mut_ptr().cast(), pixels);
        }
        done += 8;
    }
    done
}
