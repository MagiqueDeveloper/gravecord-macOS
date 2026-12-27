//! DPDFNet2 at 48 kHz, one hop (10 ms) at a time: a spectrum in, the speech in the spectrum of four hops before out.
//!
//! After the ONNX graph the model is published as (`onnx_model/dpdfnet_48khz_hr.py`, Apache-2.0). The encoder reads
//! the level of all 481 bins and the shape of the lowest 96; one decoder makes a gain per bin, the other a filter over
//! five hops for the lowest 96 bins.

use crate::layers::*;
use realfft::num_complex::Complex32;

/// Bins of a spectrum.
pub const BINS: usize = 481;
/// Bins the second decoder filters.
const LOW: usize = 96;
/// The energy of a hop at -85 dBFS: under it, a dead quiet microphone's own hiss, a hop is not speech whatever share of
/// it the gains keep.
const HISS: f32 = 7.3e-4;
/// Hops the filter reaches over.
const TAPS: usize = 5;

pub struct Net {
    erb_in: Linear<64>,
    erb_down: [(Depthwise, Linear<64>); 3],
    erb_paths: [DualPath; 2],
    df_in: [Linear<32>; 2],
    df_mix: Linear<64>,
    df_down: (Depthwise, Linear<64>),
    df_paths: [DualPath; 2],
    df_embed: Grouped,
    erb_embed: Grouped,
    embed_in: Grouped,
    embed_gru: Gru<256>,
    embed_out: Grouped,
    gain_in: Grouped,
    gain_grus: [Gru<256>; 2],
    gain_out: Grouped,
    gain_spread: Grouped,
    gain_up3: (Skip, [Depthwise; 2], Linear<64>),
    gain_up2: (Skip, [Depthwise; 2], Linear<64>),
    gain_up1: (Skip, [Depthwise; 3], Linear<64>),
    gain_skip: Skip,
    gain_last: [[f32; CH]; 3],
    gain_bias: f32,
    filter_in: Grouped,
    filter_grus: [Gru<256>; 2],
    filter_skip: Grouped,
    filter_past: [Linear<16>; 2],
    filter_mix: Linear<16>,
    filter_out: Grouped,
    level_start: Vec<f32>,
    shape_start: Vec<f32>,
}

fn ups<const N: usize>(r: &mut Reader) -> (Skip, [Depthwise; N], Linear<64>) {
    (
        Skip::read(r),
        std::array::from_fn(|_| Depthwise::read(r)),
        Linear::read(r, CH, CH),
    )
}

impl Net {
    pub fn read(bytes: &[u8]) -> Self {
        let r = &mut Reader(bytes);
        let level_start = r.f32s(BINS);
        let shape_start = r.f32s(LOW);
        // In the order of the file (`model/convert.py` prints it).
        let net = Self {
            level_start,
            shape_start,
            erb_in: Linear::read(r, 9, CH),
            erb_down: std::array::from_fn(|_| (Depthwise::read(r), Linear::read(r, CH, CH))),
            erb_paths: std::array::from_fn(|_| DualPath::read(r)),
            df_in: std::array::from_fn(|_| Linear::read_unbiased(r, 9, 32)),
            df_mix: Linear::read(r, CH, CH),
            df_down: (Depthwise::read(r), Linear::read(r, CH, CH)),
            df_paths: std::array::from_fn(|_| DualPath::read(r)),
            df_embed: Grouped::read(r, 32, 96, 16),
            erb_embed: Grouped::read(r, 32, 80, 16),
            embed_in: Grouped::read(r, 16, 64, 16),
            embed_gru: Gru::read_cell(r),
            embed_out: Grouped::read(r, 16, 16, 32),
            gain_in: Grouped::read(r, 16, 32, 16),
            gain_grus: std::array::from_fn(|_| Gru::read_cell(r)),
            gain_out: Grouped::read(r, 16, 16, 32),
            gain_spread: Grouped::read(r, 32, 16, 80),
            gain_up3: ups(r),
            gain_up2: ups(r),
            gain_up1: ups(r),
            gain_skip: Skip::read(r),
            gain_last: {
                let kernel = r.take(3 * CH);
                std::array::from_fn(|k| std::array::from_fn(|c| kernel[c * 3 + k]))
            },
            gain_bias: r.take(1)[0],
            filter_in: Grouped::read(r, 8, 64, 32),
            filter_grus: std::array::from_fn(|_| Gru::read_cell(r)),
            filter_skip: Grouped::read(r, 16, 32, 16),
            filter_past: std::array::from_fn(|_| Linear::read_unbiased(r, 32 * TAPS, TAPS)),
            filter_mix: Linear::read(r, 2 * TAPS, 2 * TAPS),
            filter_out: Grouped::read(r, 16, 16, 60),
        };
        assert!(r.0.is_empty(), "the weights file is longer than the network");
        net
    }
}

/// What the network remembers between hops, and its scratch space.
#[derive(Clone)]
pub struct State {
    level: Vec<f32>,
    shape: Vec<f32>,
    /// The last three hops' levels and shapes, oldest first.
    levels: [Vec<f32>; 3],
    shapes: [Vec<[f32; 2]>; 3],
    erb_time: [Vec<f32>; 2],
    df_time: [Vec<f32>; 2],
    embed: Vec<f32>,
    gain: [Vec<f32>; 2],
    filter: [Vec<f32>; 2],
    /// The last five hops of the filter decoder's input.
    lows: [Vec<f32>; TAPS],
    /// The last three spectra as they came, the last five after their gains, and the last three filters.
    noisy: [Vec<Complex32>; 3],
    gained: [Vec<Complex32>; TAPS],
    filters: [Vec<[Complex32; TAPS]>; 3],
    e0: Vec<f32>,
    e1: Vec<f32>,
    e2: Vec<f32>,
    e3: Vec<f32>,
    d1: Vec<f32>,
    wide: Vec<f32>,
    up: Vec<f32>,
    both: Vec<f32>,
    scratch: Vec<f32>,
}

impl State {
    pub fn new(net: &Net) -> Self {
        let map = |rows: usize| vec![0.0; rows * CH];
        Self {
            level: net.level_start.clone(),
            shape: net.shape_start.clone(),
            levels: std::array::from_fn(|_| vec![0.0; BINS]),
            shapes: std::array::from_fn(|_| vec![[0.0; 2]; LOW]),
            erb_time: std::array::from_fn(|_| map(40)),
            df_time: std::array::from_fn(|_| map(48)),
            embed: vec![0.0; 256],
            gain: std::array::from_fn(|_| vec![0.0; 256]),
            filter: std::array::from_fn(|_| vec![0.0; 256]),
            lows: std::array::from_fn(|_| map(LOW)),
            noisy: std::array::from_fn(|_| vec![Complex32::ZERO; BINS]),
            gained: std::array::from_fn(|_| vec![Complex32::ZERO; BINS]),
            filters: std::array::from_fn(|_| vec![[Complex32::ZERO; TAPS]; LOW]),
            e0: map(480),
            e1: map(160),
            e2: map(80),
            e3: map(40),
            d1: map(48),
            wide: map(480),
            up: map(480),
            both: map(2 * 48),
            scratch: vec![0.0; GRU_SCRATCH],
        }
    }
}

/// A shrinking step of the encoder: one row for every `stride` of `x`.
#[inline(always)]
fn down<const F: bool>(
    layer: &(Depthwise, Linear<64>),
    x: &[f32],
    y: &mut [f32],
    wide: &mut [f32],
    stride: usize,
) {
    let wide = &mut wide[..y.len()];
    layer.0.apply::<F>(x, wide, stride, 0, 1);
    layer.1.map::<F>(wide, y);
    relu::<F>(y);
}

/// A growing step of the gain decoder: `N` rows for every row, in place at the front of `up`.
#[inline(always)]
fn grow<const F: bool, const N: usize>(
    layer: &(Skip, [Depthwise; N], Linear<64>),
    skip: &[f32],
    up: &mut [f32],
    wide: &mut [f32],
) {
    let below = &mut up[..skip.len()];
    layer.0.add::<F>(skip, below);
    let wide = &mut wide[..N * skip.len()];
    for (n, conv) in layer.1.iter().enumerate() {
        conv.apply::<F>(below, wide, 1, n, N);
    }
    let above = &mut up[..N * skip.len()];
    layer.2.map::<F>(wide, above);
    relu::<F>(above);
}

/// The nine values around a bin in the last three hops, silence past either end.
#[inline(always)]
fn around(hops: [&[f32]; 3], bin: usize) -> [f32; 9] {
    std::array::from_fn(|n| {
        let (hop, at) = (hops[n / 3], (bin + n % 3).wrapping_sub(1));
        hop.get(at).copied().unwrap_or(0.0)
    })
}

impl Net {
    /// One hop. `spectrum` (the plain FFT of a windowed 960 samples) leaves as the speech of four hops before.
    /// Gives back the share of that hop's energy the gains keep.
    #[inline(always)]
    pub fn hop<const F: bool>(&self, s: &mut State, spectrum: &mut [Complex32]) -> f32 {
        const SCALE: f32 = 1.0 / 960.0;
        s.levels.rotate_left(1);
        s.shapes.rotate_left(1);
        for (bin, value) in spectrum.iter().enumerate() {
            let size = (value * SCALE).norm();
            let level = 10.0 * (size + 1e-10).log10();
            s.level[bin] = 0.98 * s.level[bin] + 0.02 * level;
            s.levels[2][bin] = (level - s.level[bin]) / 40.0;
            if bin < LOW {
                s.shape[bin] = 0.98 * s.shape[bin] + 0.02 * size;
                let shape = value * SCALE / (s.shape[bin] + 1e-12).sqrt();
                s.shapes[2][bin] = [shape.re, shape.im];
            }
        }

        // Levels: 480 bins (the last one is left out) to 40 rows, then across and along them.
        let hops = [0, 1, 2].map(|hop| &s.levels[hop][..480]);
        for (bin, out) in s.e0.as_chunks_mut::<CH>().0.iter_mut().enumerate() {
            self.erb_in.apply::<F>(&around(hops, bin), out);
        }
        relu::<F>(&mut s.e0);
        down::<F>(&self.erb_down[0], &s.e0, &mut s.e1, &mut s.wide, 3);
        down::<F>(&self.erb_down[1], &s.e1, &mut s.e2, &mut s.wide, 2);
        down::<F>(&self.erb_down[2], &s.e2, &mut s.e3, &mut s.wide, 2);
        let deep = &mut s.up[..40 * CH];
        deep.copy_from_slice(&s.e3);
        for (path, state) in self.erb_paths.iter().zip(&mut s.erb_time) {
            path.apply::<F>(deep, state, &mut s.both, &mut s.scratch);
        }

        // Shapes: 96 bins to 48 rows. The real parts make half of the channels, the imaginary parts the other.
        s.lows.rotate_left(1);
        let wide = &mut s.wide[..LOW * CH];
        for (bin, out) in wide.as_chunks_mut::<CH>().0.iter_mut().enumerate() {
            for (part, (layer, out)) in self.df_in.iter().zip(out.as_chunks_mut::<32>().0).enumerate() {
                let x: [f32; 9] = std::array::from_fn(|n| {
                    let at = (bin + n % 3).wrapping_sub(1);
                    s.shapes[n / 3].get(at).map_or(0.0, |shape| shape[part])
                });
                layer.apply::<F>(&x, out);
            }
        }
        self.df_mix.map::<F>(wide, &mut s.lows[TAPS - 1]);
        relu::<F>(&mut s.lows[TAPS - 1]);
        down::<F>(&self.df_down, &s.lows[TAPS - 1], &mut s.d1, &mut s.wide, 2);
        for (path, state) in self.df_paths.iter().zip(&mut s.df_time) {
            path.apply::<F>(&mut s.d1, state, &mut s.both, &mut s.scratch);
        }

        // Both together, through one recurrent layer.
        let mut embedded = [0.0; 1024];
        let (from_levels, from_shapes) = embedded.split_at_mut(512);
        self.erb_embed.apply::<F>(deep, from_levels);
        self.df_embed.apply::<F>(&s.d1, from_shapes);
        relu::<F>(&mut embedded);
        let mut narrow = [0.0; 256];
        self.embed_in.apply::<F>(&embedded, &mut narrow);
        relu::<F>(&mut narrow);
        self.embed_gru
            .step::<F>(&narrow, &mut s.embed, &mut s.scratch);
        let mut embedding = [0.0; 512];
        self.embed_out.apply::<F>(&s.embed, &mut embedding);
        relu::<F>(&mut embedding);

        // A gain for each bin.
        self.gain_in.apply::<F>(&embedding, &mut narrow);
        relu::<F>(&mut narrow);
        let [first, second] = &mut s.gain;
        self.gain_grus[0].step::<F>(&narrow, first, &mut s.scratch);
        self.gain_grus[1].step::<F>(first, second, &mut s.scratch);
        let mut spread = [0.0; 512];
        self.gain_out.apply::<F>(second, &mut spread);
        relu::<F>(&mut spread);
        let rows = &mut s.up[..40 * CH];
        self.gain_spread.apply::<F>(&spread, rows);
        relu::<F>(rows);
        grow::<F, 2>(&self.gain_up3, &s.e3, &mut s.up, &mut s.wide);
        grow::<F, 2>(&self.gain_up2, &s.e2, &mut s.up, &mut s.wide);
        grow::<F, 3>(&self.gain_up1, &s.e1, &mut s.up, &mut s.wide);
        self.gain_skip.add::<F>(&s.e0, &mut s.up);
        let rows = s.up.as_chunks::<CH>().0;
        let silence = [0.0; CH];
        let gain = |bin: usize| {
            let before = if bin == 0 { &silence } else { &rows[bin - 1] };
            let after = rows.get(bin + 1).unwrap_or(&silence);
            let here = &rows[bin];
            let kernel = &self.gain_last;
            sigmoid::<F>(convolve_all::<F>(kernel, [before, here, after]) + self.gain_bias)
        };
        // The gains belong to the hop two before this one.
        s.noisy.rotate_left(1);
        s.noisy[2].copy_from_slice(spectrum);
        s.gained.rotate_left(1);
        let (mut energy, mut kept) = (HISS, 0.0f32);
        let mut last = [0.0; 2];
        for (bin, (out, noisy)) in s.gained[TAPS - 1].iter_mut().zip(&s.noisy[0]).enumerate() {
            // The last bin takes the gain two bins under it: the row of 480 mirrored.
            let gain = if bin < 480 { gain(bin) } else { last[0] };
            last = [last[1], gain];
            *out = noisy * gain;
            energy += noisy.norm_sqr();
            kept += out.norm_sqr();
        }

        // A filter over five hops for each of the lowest bins.
        self.filter_in.apply::<F>(&embedding, &mut narrow);
        relu::<F>(&mut narrow);
        let [first, second] = &mut s.filter;
        self.filter_grus[0].step::<F>(&narrow, first, &mut s.scratch);
        self.filter_grus[1].step::<F>(first, second, &mut s.scratch);
        self.filter_skip.apply::<F>(&embedding, &mut narrow);
        for (value, recurrent) in narrow.iter_mut().zip(second.iter()) {
            *value += recurrent;
        }
        let mut shared = [0.0; 960];
        self.filter_out.apply::<F>(&narrow, &mut shared);
        s.filters.rotate_left(1);
        let shared = shared.as_chunks::<{ 2 * TAPS }>().0;
        for (bin, (filter, shared)) in s.filters[2].iter_mut().zip(shared).enumerate() {
            let mut past = [0.0; 2 * TAPS];
            for (half, (layer, out)) in self
                .filter_past
                .iter()
                .zip(past.as_chunks_mut::<TAPS>().0)
                .enumerate()
            {
                // The kernel runs channel by channel, each with its five hops.
                let mut x = [0.0; 32 * TAPS];
                for (hop, low) in s.lows.iter().enumerate() {
                    let row = &low[bin * CH + half * 32..][..32];
                    for (channel, value) in row.iter().enumerate() {
                        x[channel * TAPS + hop] = *value;
                    }
                }
                layer.apply::<F>(&x, out);
            }
            let mut own = [0.0; 2 * TAPS];
            self.filter_mix.apply::<F>(&past, &mut own);
            *filter = std::array::from_fn(|tap| {
                let value = |n: usize| tanh::<F>(shared[n]) + own[n].max(0.0);
                Complex32::new(value(2 * tap), value(2 * tap + 1))
            });
        }
        for (bin, out) in spectrum.iter_mut().enumerate() {
            *out = if bin < LOW {
                (0..TAPS)
                    .map(|tap| s.gained[tap][bin] * s.filters[0][bin][tap])
                    .sum()
            } else {
                s.gained[2][bin]
            };
        }
        kept / energy
    }
}
