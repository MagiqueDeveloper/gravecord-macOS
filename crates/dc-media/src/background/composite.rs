//! The picture work around the segmentation model, ported from the official engine's MediaPipe graphs (embedded as
//! text in `discord_voice.node`, shaders in `mediapipe.dll`, both under `design/snapshot/desktop/modules/
//! discord_voice-1/discord_voice/`):
//!
//! * the mask is smoothed twice with a bilateral filter (`sigma_space` 10 then 3, `sigma_color` 0.3), then against
//!   the previous mask with `SegmentationSmoothingCalculator` (`combine_with_previous_ratio` 0.95, the default the
//!   graph builder writes when the caller passes none);
//! * Blur runs `BlurCalculator`: `iterations` (5 by default) pairs of horizontal and vertical passes of a 7-tap
//!   linear-sampling Gaussian whose step is `iterations - pass + 1` texels, where a tap that lands on the person is
//!   replaced by the centre texel so the person does not bleed into the blurred room;
//! * both modes end in `LightWrapCalculator`: `mix(background, camera, mask >= threshold ? mask : 0)`.
//!
//! Masks are `f32` in 0..1, one per pixel, 1 on the person.

use crate::lanes::{self, Lanes, Work};
use std::num::NonZeroUsize;

/// The graph's `$segmentation_smoothing_ratio` default.
pub const SMOOTHING_RATIO: f32 = 0.95;
/// The graph's `$blur_iterations` default.
pub const BLUR_ITERATIONS: usize = 5;
/// The replacement graph's `$confidence_threshold` default.
pub const CONFIDENCE_THRESHOLD: f32 = 0.0;
/// The two `BilateralFilterCalculator` nodes: (`sigma_space`, `sigma_color`).
pub const BILATERAL: [(f32, f32); 2] = [(10.0, 0.3), (3.0, 0.3)];

// The blur shader's constants (rastergrid's linear-sampling Gaussian).
const OFFSETS: [f32; 3] = [1.411_764_7, 3.294_117_6, 5.176_470_6];
const WEIGHT_0: f32 = 0.196_482_55;
const WEIGHTS: [f32; 3] = [0.296_906_96, 0.094_470_4, 0.010_381_362];

/// A mask at its own size.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub width: usize,
    pub height: usize,
    pub values: Vec<f32>,
}

impl Mask {
    /// Everything background: what is used before the first mask arrives, so the room never shows unprocessed.
    pub fn background(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            values: vec![0.0; width * height],
        }
    }
}

/// How many threads a frame's work is split across.
fn threads() -> usize {
    std::thread::available_parallelism()
        .map(NonZeroUsize::get)
        .unwrap_or(1)
        .clamp(1, 8)
}

/// Runs `work(first_row, rows)` over `out` split into bands of whole rows, one band per thread.
fn bands<T: Send>(out: &mut [T], row_len: usize, work: impl Fn(usize, &mut [T]) + Sync) {
    let rows = out.len() / row_len.max(1);
    let per = rows.div_ceil(threads()).max(1);
    if per >= rows {
        work(0, out);
        return;
    }
    std::thread::scope(|scope| {
        for (index, band) in out.chunks_mut(per * row_len).enumerate() {
            let work = &work;
            scope.spawn(move || work(index * per, band));
        }
    });
}

/// The model's input: the RGBA frame stretched to `width` x `height` (MediaPipe's `ImageToTensorCalculator` without
/// keeping the aspect ratio), RGB in 0..1, sampled bilinearly at pixel centres.
pub fn model_input(
    rgba: &[u8],
    frame_w: usize,
    frame_h: usize,
    width: usize,
    height: usize,
    out: &mut Vec<f32>,
) {
    out.clear();
    out.resize(width * height * 3, 0.0);
    if frame_w == 0 || frame_h == 0 {
        return;
    }
    let sx = frame_w as f32 / width as f32;
    let sy = frame_h as f32 / height as f32;
    for y in 0..height {
        let fy = ((y as f32 + 0.5) * sy - 0.5).clamp(0.0, (frame_h - 1) as f32);
        let (y0, ty) = (fy.floor() as usize, fy.fract());
        let y1 = (y0 + 1).min(frame_h - 1);
        for x in 0..width {
            let fx = ((x as f32 + 0.5) * sx - 0.5).clamp(0.0, (frame_w - 1) as f32);
            let (x0, tx) = (fx.floor() as usize, fx.fract());
            let x1 = (x0 + 1).min(frame_w - 1);
            for c in 0..3 {
                let at = |yy: usize, xx: usize| f32::from(rgba[(yy * frame_w + xx) * 4 + c]);
                let top = at(y0, x0) * (1.0 - tx) + at(y0, x1) * tx;
                let bottom = at(y1, x0) * (1.0 - tx) + at(y1, x1) * tx;
                out[(y * width + x) * 3 + c] = (top * (1.0 - ty) + bottom * ty) / 255.0;
            }
        }
    }
}

/// A bilateral filter guided by the mask itself, run as a horizontal then a vertical pass. `sigma_space` is in mask
/// pixels.
pub fn bilateral(mask: &mut Mask, sigma_space: f32, sigma_color: f32) {
    if sigma_space <= 0.0 || mask.width == 0 || mask.height == 0 {
        return;
    }
    let radius = (2.0 * sigma_space).ceil() as usize;
    let space: Vec<f32> = (0..=radius)
        .map(|d| (-((d * d) as f32) / (2.0 * sigma_space * sigma_space)).exp())
        .collect();
    let mut sides = (mask.width, mask.height);
    let mut turned = vec![0.0; mask.values.len()];
    // Along the rows, the result turned on its side, and the same once more.
    for _ in 0..2 {
        lanes::run(Bilateral {
            from: &mask.values,
            width: sides.0,
            space: &space,
            color: 1.0 / (2.0 * sigma_color * sigma_color),
            to: &mut turned,
        });
        std::mem::swap(&mut mask.values, &mut turned);
        sides = (sides.1, sides.0);
    }
}

/// One pass along the rows of `from`. The rows of the result are the columns of `to`.
struct Bilateral<'a> {
    from: &'a [f32],
    width: usize,
    /// The weights by distance.
    space: &'a [f32],
    color: f32,
    to: &'a mut [f32],
}

impl Work for Bilateral<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let (width, radius) = (self.width, self.space.len() - 1);
        let height = self.from.len() / width;
        let color = lanes.set(self.color);
        let mut line = vec![0.0; radius + width.next_multiple_of(8) + radius + 8];
        // How alike two values are is the same seen from either: for each distance, by the place of the left one.
        let stride = line.len();
        let mut alike = vec![1.0; stride * (radius + 1)];
        let mut out = vec![0.0; width.next_multiple_of(8)];
        for (y, row) in self.from.chunks_exact(width).enumerate() {
            line[..radius].fill(row[0]);
            line[radius..][..width].copy_from_slice(row);
            line[radius + width..].fill(row[width - 1]);
            for (distance, alike) in alike.chunks_exact_mut(stride).enumerate().skip(1) {
                for at in (0..radius + width).step_by(8) {
                    let near = lanes.load_at(&line, at);
                    let diff = lanes.sub(lanes.load_at(&line, at + distance), near);
                    let square = lanes.mul(lanes.sub(lanes.set(0.0), diff), diff);
                    lanes.store_at(exp(lanes, lanes.mul(square, color)), alike, at);
                }
            }
            for x in (0..width).step_by(8) {
                let (mut sum, mut total) = (lanes.set(0.0), lanes.set(0.0));
                for tap in 0..=2 * radius {
                    let distance = tap.abs_diff(radius);
                    let left = x + tap.min(radius);
                    let weight = lanes.load_at(&alike[distance * stride..][..stride], left);
                    let weight = lanes.mul(lanes.set(self.space[distance]), weight);
                    let value = lanes.load_at(&line, x + tap);
                    sum = lanes.add(sum, lanes.mul(value, weight));
                    total = lanes.add(total, weight);
                }
                lanes.store_at(lanes.div(sum, total), &mut out, x);
            }
            for (x, value) in out[..width].iter().enumerate() {
                self.to[x * height + y] = *value;
            }
        }
    }
}

/// `exp` of eight numbers that are zero or less.
#[inline(always)]
fn exp<L: Lanes>(lanes: L, value: L::Eight) -> L::Eight {
    // So close to zero that the nearest number to the result is 1: most of a mask is all but flat.
    const FLAT: f32 = -1.0 / (1 << 26) as f32;
    if lanes.all_above(value, lanes.set(FLAT)) {
        return lanes.set(1.0);
    }
    let mut values = [0.0; 8];
    lanes.store(value, &mut values);
    for value in &mut values {
        *value = if *value > FLAT { 1.0 } else { value.exp() };
    }
    lanes.load(&values)
}

/// `SegmentationSmoothingCalculator`'s shader: pulls an uncertain new value towards the previous one.
pub fn smooth_with_previous(current: &mut [f32], previous: &[f32], ratio: f32) {
    const C1: f32 = 5.68842;
    const C2: f32 = -0.748699;
    const C3: f32 = -57.8051;
    const C4: f32 = 291.309;
    const C5: f32 = -624.717;
    for (new, &prev) in current.iter_mut().zip(previous) {
        let t = *new - 0.5;
        let x = t * t;
        let uncertainty = 1.0 - (x * (C1 + x * (C2 + x * (C3 + x * (C4 + x * C5))))).min(1.0);
        *new += (prev - *new) * (uncertainty * ratio);
    }
}

/// Where each of `to` pixels along one axis samples a picture `from` pixels long, bilinear at pixel centres: the two
/// source indices and the weight of the second.
fn axis(from: usize, to: usize) -> Vec<(usize, usize, f32)> {
    if from == 0 {
        return vec![(0, 0, 0.0); to];
    }
    let scale = from as f32 / to.max(1) as f32;
    (0..to)
        .map(|i| {
            let f = ((i as f32 + 0.5) * scale - 0.5).clamp(0.0, (from - 1) as f32);
            let i0 = f.floor() as usize;
            (i0, (i0 + 1).min(from - 1), f - i0 as f32)
        })
        .collect()
}

/// One row of `mask` sampled at another size: `row` from [`axis`] over its height, `xs` over its width.
fn sample_row(
    mask: &Mask,
    (y0, y1, ty): (usize, usize, f32),
    xs: &[(usize, usize, f32)],
    out: &mut [f32],
) {
    let top = &mask.values[y0 * mask.width..][..mask.width];
    let bottom = &mask.values[y1 * mask.width..][..mask.width];
    for (value, &(x0, x1, tx)) in out.iter_mut().zip(xs) {
        let upper = top[x0] * (1.0 - tx) + top[x1] * tx;
        let lower = bottom[x0] * (1.0 - tx) + bottom[x1] * tx;
        *value = upper * (1.0 - ty) + lower * ty;
    }
}

/// [`axis`] for eight places at a time: the source indices, and the weight of the second. After the end it is index 0.
struct Places {
    near: [u32; 8],
    far: [u32; 8],
    weight: [f32; 8],
}

fn places(axis: &[(usize, usize, f32)]) -> Vec<Places> {
    let eight = |axis: &[(usize, usize, f32)]| {
        let mut places = Places {
            near: [0; 8],
            far: [0; 8],
            weight: [0.0; 8],
        };
        for (i, (near, far, weight)) in axis.iter().enumerate() {
            (places.near[i], places.far[i], places.weight[i]) = (*near as u32, *far as u32, *weight);
        }
        places
    };
    axis.chunks(8).map(eight).collect()
}

/// `row` stretched along the places `xs`.
#[inline(always)]
fn stretch<L: Lanes>(lanes: L, row: &[f32], xs: &[Places], out: &mut [f32]) {
    for (at, xs) in xs.iter().enumerate() {
        let (near, far) = (lanes.pick(row, &xs.near), lanes.pick(row, &xs.far));
        let weight = lanes.load(&xs.weight);
        let value = lanes.mix(near, far, lanes.sub(lanes.set(1.0), weight), weight);
        lanes.store_at(value, out, at * 8);
    }
}

/// Writes the opaque pixels between two rows of red, green and blue.
#[inline(always)]
fn put_between<L: Lanes>(lanes: L, [top, bottom]: [&[f32]; 2], weight: f32, line: &mut [u8]) {
    let width = line.len() / 4;
    let (near, far) = (lanes.set(1.0 - weight), lanes.set(weight));
    let (eights, rest) = line.as_chunks_mut::<4>().0.as_chunks_mut::<8>();
    let mut spare = [[0; 4]; 8];
    let last = (!rest.is_empty()).then_some(&mut spare);
    for (at, eight) in eights.iter_mut().chain(last).enumerate() {
        let mut colours = [lanes.set(0.0); 3];
        for (colour, value) in colours.iter_mut().enumerate() {
            let place = colour * width + at * 8;
            // In the last eight the numbers after the end of the row are of the next colour, and not used.
            *value = lanes.mix(lanes.load_at(top, place), lanes.load_at(bottom, place), near, far);
        }
        lanes.put_colours(colours, eight);
    }
    rest.copy_from_slice(&spare[..rest.len()]);
}

/// The two rows a stretched one is mixed from, each stretched across once.
struct Pair {
    /// Which rows they are.
    rows: [usize; 2],
    lines: [Vec<f32>; 2],
}

impl Pair {
    fn new(len: usize) -> Self {
        Self {
            rows: [usize::MAX; 2],
            lines: [vec![0.0; len], vec![0.0; len]],
        }
    }

    /// Has `stretch` make the lines of rows `top` and `bottom` that are not there yet.
    #[inline(always)]
    fn hold(&mut self, [top, bottom]: [usize; 2], mut stretch: impl FnMut(usize, &mut [f32])) -> [&[f32]; 2] {
        if self.rows[0] != top && self.rows[1] == top {
            self.rows.swap(0, 1);
            self.lines.swap(0, 1);
        }
        for (at, row) in [top, bottom].into_iter().enumerate() {
            if self.rows[at] != row {
                stretch(row, &mut self.lines[at]);
                self.rows[at] = row;
            }
        }
        [&self.lines[0], &self.lines[1]]
    }
}

/// The mask stretched to `width` x `height`, bilinear at pixel centres.
pub fn upsample(mask: &Mask, width: usize, height: usize, out: &mut Vec<f32>) {
    out.clear();
    out.resize(width * height, 0.0);
    if mask.width == 0 || mask.height == 0 || width == 0 {
        return;
    }
    let xs = axis(mask.width, width);
    let ys = axis(mask.height, height);
    bands(out, width, |first, band| {
        for (row, line) in band.chunks_exact_mut(width).enumerate() {
            sample_row(mask, ys[first + row], &xs, line);
        }
    });
}

/// Rows of red, then of green, then of blue.
type Band = std::sync::RwLock<Vec<f32>>;

/// Work buffers for [`blur`], kept between frames: the blur-size mask and the two picture buffers the passes
/// alternate between, each split into one band of rows per thread.
#[derive(Default)]
pub struct BlurBuffers {
    mask: Vec<f32>,
    front: Vec<Band>,
    back: Vec<Band>,
    /// (width, height, rows per band) the bands were made for.
    shape: (usize, usize, usize),
}

/// Linear interpolation along one axis with the texture clamped to its edge.
#[derive(Clone, Copy)]
struct Tap {
    /// Whole texels from the centre to the lower neighbour (may be negative).
    base: isize,
    frac: f32,
    weight: f32,
}

fn taps(step: f32) -> [Tap; 6] {
    let make = |offset: f32, weight: f32| {
        let base = offset.floor();
        Tap {
            base: base as isize,
            frac: offset - base,
            weight,
        }
    };
    [
        make(OFFSETS[0] * step, WEIGHTS[0]),
        make(-OFFSETS[0] * step, WEIGHTS[0]),
        make(OFFSETS[1] * step, WEIGHTS[1]),
        make(-OFFSETS[1] * step, WEIGHTS[1]),
        make(OFFSETS[2] * step, WEIGHTS[2]),
        make(-OFFSETS[2] * step, WEIGHTS[2]),
    ]
}

/// A blur pass over the rows of one band.
struct Pass<'a> {
    rows: &'a Rows<'a>,
    mask: &'a [f32],
    first: usize,
    step: f32,
    horizontal: bool,
    out: &'a mut [f32],
}

impl Work for Pass<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let taps = taps(self.step);
        let width = self.rows.width;
        // The farthest texel that a tap reads.
        let reach = (OFFSETS[2] * self.step).ceil() as usize + 1;
        // The three colours and the mask with their ends drawn out, for the taps that reach past them.
        let mut wide = [const { Vec::new() }; 4];
        if self.horizontal {
            wide = [(); 4].map(|()| vec![0.0; width.next_multiple_of(8) + 2 * reach + 8]);
        }
        let last = self.mask.len() / width - 1;
        for (row, out) in self.out.chunks_exact_mut(3 * width).enumerate() {
            let y = self.first + row;
            let center = self.rows.row(y);
            if self.horizontal {
                let sources = center.chunks_exact(width).chain([&self.mask[y * width..][..width]]);
                for (wide, source) in wide.iter_mut().zip(sources) {
                    wide[..reach].fill(source[0]);
                    wide[reach..][..width].copy_from_slice(source);
                    wide[reach + width..].fill(source[width - 1]);
                }
                let [r, g, b, mask] = &wide;
                let from = |tap: Tap, texel: usize| {
                    let at = reach.saturating_add_signed(tap.base) + texel;
                    ([&r[at..], &g[at..], &b[at..]], &mask[at..])
                };
                blur_row(lanes, center, taps.map(|tap| [from(tap, 0), from(tap, 1)]), &taps, out);
            } else {
                let from = |tap: Tap, texel: usize| {
                    let row = (y + texel).saturating_add_signed(tap.base).min(last);
                    let colours = self.rows.row(row);
                    let colours = [0, 1, 2].map(|colour| &colours[colour * width..][..width]);
                    (colours, &self.mask[row * width..][..width])
                };
                blur_row(lanes, center, taps.map(|tap| [from(tap, 0), from(tap, 1)]), &taps, out);
            }
        }
    }
}

/// Red, green and blue of a row, and its mask.
type Texels<'a> = ([&'a [f32]; 3], &'a [f32]);

/// One row of a blur pass: `sources` are the two rows of texels each tap lies between.
#[inline(always)]
fn blur_row<L: Lanes>(lanes: L, center: &[f32], sources: [[Texels; 2]; 6], taps: &[Tap; 6], out: &mut [f32]) {
    let width = center.len() / 3;
    let (red, rest) = out.split_at_mut(width);
    let (green, blue) = rest.split_at_mut(width);
    let out = [red, green, blue];
    let center = [0, 1, 2].map(|colour| &center[colour * width..][..width]);
    let mut weights = [[lanes.set(0.0); 3]; 6];
    for (weights, tap) in weights.iter_mut().zip(taps) {
        *weights = [lanes.set(1.0 - tap.frac), lanes.set(tap.frac), lanes.set(tap.weight)];
    }
    for x in (0..width).step_by(8) {
        let red = lanes.load_at(center[0], x);
        let green = lanes.load_at(center[1], x);
        let blue = lanes.load_at(center[2], x);
        let weight = lanes.set(WEIGHT_0);
        // Written out for each colour so that the sums stay in registers.
        let mut r = lanes.mul(red, weight);
        let mut g = lanes.mul(green, weight);
        let mut b = lanes.mul(blue, weight);
        for ([(low, low_mask), (high, high_mask)], weights) in sources.iter().zip(&weights) {
            let (low_mask, high_mask) = (lanes.load_at(low_mask, x), lanes.load_at(high_mask, x));
            let person = lanes.mix(low_mask, high_mask, weights[0], weights[1]);
            r = lanes.add(r, sample(lanes, low[0], high[0], x, red, person, weights));
            g = lanes.add(g, sample(lanes, low[1], high[1], x, green, person, weights));
            b = lanes.add(b, sample(lanes, low[2], high[2], x, blue, person, weights));
        }
        lanes.store_at(r, out[0], x);
        lanes.store_at(g, out[1], x);
        lanes.store_at(b, out[2], x);
    }
}

/// `sample_frame` of the blur shader for one tap, by its weight: the sample mixed towards the centre texel where it is
/// the person.
#[inline(always)]
fn sample<L: Lanes>(
    lanes: L,
    low: &[f32],
    high: &[f32],
    x: usize,
    center: L::Eight,
    person: L::Eight,
    [near, far, weight]: &[L::Eight; 3],
) -> L::Eight {
    let sample = lanes.mix(lanes.load_at(low, x), lanes.load_at(high, x), *near, *far);
    lanes.mul(lanes.add(sample, lanes.mul(lanes.sub(center, sample), person)), *weight)
}

fn write_band(band: &Band) -> std::sync::RwLockWriteGuard<'_, Vec<f32>> {
    band.write().unwrap_or_else(|e| e.into_inner())
}

/// The rows the passes read: one read guard per band of `per` rows.
struct Rows<'a> {
    guards: Vec<std::sync::RwLockReadGuard<'a, Vec<f32>>>,
    per: usize,
    width: usize,
}

impl<'a> Rows<'a> {
    fn read(bands: &'a [Band], per: usize, width: usize) -> Self {
        Self {
            guards: bands
                .iter()
                .map(|band| band.read().unwrap_or_else(|e| e.into_inner()))
                .collect(),
            per,
            width,
        }
    }

    /// Red, green and blue of row `y`, one after the other.
    fn row(&self, y: usize) -> &[f32] {
        &self.guards[y / self.per][(y % self.per) * 3 * self.width..][..3 * self.width]
    }
}

/// Averages of [`BLUR_SCALE`] by [`BLUR_SCALE`] pixels of a frame, from row `first` of the result on.
struct Halve<'a> {
    rgba: &'a [u8],
    width: usize,
    height: usize,
    first: usize,
    out: &'a mut [f32],
}

impl Work for Halve<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let width = self.width.div_ceil(BLUR_SCALE);
        let four = lanes.set(4.0);
        for (row, line) in self.out.chunks_exact_mut(3 * width).enumerate() {
            let y = (self.first + row) * BLUR_SCALE;
            let rows = y..(y + BLUR_SCALE).min(self.height);
            let source = |y: usize| self.rgba[y * self.width * 4..][..self.width * 4].as_chunks::<4>().0;
            let mut done = 0;
            if rows.len() == 2 {
                let rows = source(y).as_chunks::<16>().0.iter().zip(source(y + 1).as_chunks::<16>().0);
                for (top, bottom) in rows {
                    let (top, bottom) = (lanes.pairs(top), lanes.pairs(bottom));
                    for colour in 0..3 {
                        let sum = lanes.add(top[colour], bottom[colour]);
                        lanes.store_at(lanes.div(sum, four), &mut line[colour * width..][..width], done);
                    }
                    done += 8;
                }
            }
            for x in done..width {
                let columns = x * BLUR_SCALE..((x + 1) * BLUR_SCALE).min(self.width);
                let count = (rows.len() * columns.len()) as f32;
                for colour in 0..3 {
                    let pixels = rows.clone().flat_map(|y| &source(y)[columns.clone()]);
                    let sum: f32 = pixels.map(|pixel| f32::from(pixel[colour])).sum();
                    line[colour * width + x] = sum / count;
                }
            }
        }
    }
}

/// Stretches the blurred room back to the size of the frame, from row `first` of it on.
struct Enlarge<'a> {
    rows: &'a Rows<'a>,
    width: usize,
    xs: &'a [Places],
    ys: &'a [(usize, usize, f32)],
    out: &'a mut [u8],
}

impl Work for Enlarge<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let (small, width) = (self.rows.width, self.width);
        let mut pair = Pair::new(3 * width);
        for (line, (top, bottom, weight)) in self.out.chunks_exact_mut(width * 4).zip(self.ys) {
            let rows = pair.hold([*top, *bottom], |row, line| {
                for (from, to) in self.rows.row(row).chunks_exact(small).zip(line.chunks_exact_mut(width)) {
                    stretch(lanes, from, self.xs, to);
                }
            });
            put_between(lanes, rows, *weight, line);
        }
    }
}

/// How much smaller than the frame the room is blurred. The official engine blurs on the GPU at the frame's own size
/// (`BlurCalculator` takes `throttled_input_video`), with the mask at the model's size (`blurred_segmentation_gpu`,
/// 256x256 or 256x144). The CPU here blurs a half-size copy with half the step, which is the same blur in frame
/// pixels, and still has more texels across than the mask (640 / 2 = 320 > 256).
pub const BLUR_SCALE: usize = 2;

/// The blurred room behind the person, as `BlurCalculator` makes it, written into `background` (RGBA, frame size).
/// `mask` may be at any size (the model's): it is sampled bilinearly, as the shader's texture lookup does.
///
/// All passes run on one set of threads, one band of rows each, meeting at a barrier between passes: starting threads
/// for each of the ten passes cost more than the passes themselves at 640x480.
pub fn blur(
    rgba: &[u8],
    width: usize,
    height: usize,
    mask: &Mask,
    iterations: usize,
    buffers: &mut BlurBuffers,
    background: &mut Vec<u8>,
) {
    background.clear();
    background.resize(width * height * 4, 255);
    if width == 0 || height == 0 || rgba.len() < width * height * 4 {
        return;
    }
    let (sw, sh) = (
        width.div_ceil(BLUR_SCALE).max(1),
        height.div_ceil(BLUR_SCALE).max(1),
    );
    buffers.mask.clear();
    buffers.mask.resize(sw * sh, 0.0);
    if mask.width > 0 && mask.height > 0 {
        let xs = axis(mask.width, sw);
        let ys = axis(mask.height, sh);
        for (y, line) in buffers.mask.chunks_exact_mut(sw).enumerate() {
            sample_row(mask, ys[y], &xs, line);
        }
    }
    let per = sh.div_ceil(threads().min(sh).max(1));
    let workers = sh.div_ceil(per);
    if buffers.shape != (sw, sh, per) || buffers.front.len() != workers {
        let make = || -> Vec<Band> {
            (0..workers)
                .map(|i| Band::new(vec![0.0; per.min(sh - i * per) * 3 * sw]))
                .collect()
        };
        buffers.front = make();
        buffers.back = make();
        buffers.shape = (sw, sh, per);
    }
    // Whether a pass is horizontal, and its step.
    let passes: Vec<(bool, f32)> = (0..2 * iterations)
        .map(|pass| {
            let step = (iterations - pass / 2 + 1) as f32 / BLUR_SCALE as f32;
            (pass % 2 == 0, step)
        })
        .collect();
    let up_x = places(&axis(sw, width));
    let up_y = axis(sh, height);
    let barrier = std::sync::Barrier::new(workers);
    let out_rows = per * BLUR_SCALE;
    let (front, back, small_mask) = (&buffers.front, &buffers.back, &buffers.mask[..]);
    let result = if passes.len().is_multiple_of(2) {
        front
    } else {
        back
    };
    std::thread::scope(|scope| {
        let mut outs = background.chunks_mut(out_rows * width * 4);
        for index in 0..workers {
            let out = outs.next();
            let (passes, barrier, up_x, up_y) = (&passes, &barrier, &up_x, &up_y);
            scope.spawn(move || {
                let first = index * per;
                lanes::run(Halve {
                    rgba,
                    width,
                    height,
                    first,
                    out: &mut write_band(&front[index]),
                });
                barrier.wait();
                for (pass, (horizontal, step)) in passes.iter().enumerate() {
                    let (src, dst) = if pass % 2 == 0 {
                        (front, back)
                    } else {
                        (back, front)
                    };
                    {
                        lanes::run(Pass {
                            rows: &Rows::read(src, per, sw),
                            mask: small_mask,
                            first,
                            step: *step,
                            horizontal: *horizontal,
                            out: &mut write_band(&dst[index]),
                        });
                    }
                    barrier.wait();
                }
                // Back to frame size, bilinear.
                let Some(out) = out else {
                    return;
                };
                lanes::run(Enlarge {
                    rows: &Rows::read(result, per, sw),
                    width,
                    xs: up_x,
                    ys: &up_y[index * out_rows..],
                    out,
                });
            });
        }
    });
}

/// An RGBA picture scaled to cover `width` x `height` and centred, bilinear.
pub fn cover(
    source: &[u8],
    source_w: usize,
    source_h: usize,
    width: usize,
    height: usize,
) -> Vec<u8> {
    let mut out = vec![255; width * height * 4];
    if source_w == 0 || source_h == 0 || width == 0 || source.len() < source_w * source_h * 4 {
        return out;
    }
    let scale = (width as f32 / source_w as f32).max(height as f32 / source_h as f32);
    let offset_x = (source_w as f32 * scale - width as f32) / 2.0;
    let offset_y = (source_h as f32 * scale - height as f32) / 2.0;
    let xs: Vec<(usize, usize, f32)> = (0..width)
        .map(|x| {
            let fx =
                (((x as f32 + 0.5 + offset_x) / scale) - 0.5).clamp(0.0, (source_w - 1) as f32);
            let x0 = fx.floor() as usize;
            (x0, (x0 + 1).min(source_w - 1), fx - x0 as f32)
        })
        .collect();
    let xs = places(&xs);
    let ys: Vec<(usize, usize, f32)> = (0..height)
        .map(|y| {
            let fy =
                (((y as f32 + 0.5 + offset_y) / scale) - 0.5).clamp(0.0, (source_h - 1) as f32);
            let y0 = fy.floor() as usize;
            (y0, (y0 + 1).min(source_h - 1), fy.fract())
        })
        .collect();
    bands(&mut out, width * 4, |first, band| {
        lanes::run(Cover {
            source: source.as_chunks().0,
            source_w,
            xs: &xs,
            ys: &ys[first..],
            width,
            out: band,
        });
    });
    out
}

struct Cover<'a> {
    source: &'a [[u8; 4]],
    source_w: usize,
    xs: &'a [Places],
    ys: &'a [(usize, usize, f32)],
    width: usize,
    out: &'a mut [u8],
}

impl Work for Cover<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let width = self.width;
        let mut pair = Pair::new(3 * width);
        for (line, (top, bottom, weight)) in self.out.chunks_exact_mut(width * 4).zip(self.ys) {
            let rows = pair.hold([*top, *bottom], |row, line| {
                let source = &self.source[row * self.source_w..][..self.source_w];
                for (at, xs) in self.xs.iter().enumerate() {
                    let (near, far) = (lanes.pick_colours(source, &xs.near), lanes.pick_colours(source, &xs.far));
                    let weight = lanes.load(&xs.weight);
                    let rest = lanes.sub(lanes.set(1.0), weight);
                    for colour in 0..3 {
                        let value = lanes.mix(near[colour], far[colour], rest, weight);
                        lanes.store_at(value, &mut line[colour * width..][..width], at * 8);
                    }
                }
            });
            put_between(lanes, rows, *weight, line);
        }
    }
}

/// `LightWrapCalculator`'s mix, in place: the camera where the mask says person, `background` elsewhere. `mask` may be
/// at any size; it is sampled bilinearly at each pixel, as the shader's texture lookup does.
pub fn light_wrap(
    camera: &mut [u8],
    width: usize,
    height: usize,
    background: &[u8],
    mask: &Mask,
    threshold: f32,
) {
    if width == 0
        || height == 0
        || mask.width == 0
        || mask.height == 0
        || camera.len() < width * height * 4
        || background.len() < width * height * 4
    {
        return;
    }
    let xs = places(&axis(mask.width, width));
    let ys = axis(mask.height, height);
    bands(
        &mut camera[..width * height * 4],
        width * 4,
        |first, band| {
            lanes::run(LightWrap {
                camera: band,
                background: &background[first * width * 4..],
                mask,
                threshold,
                xs: &xs,
                ys: &ys[first..],
                width,
            });
        },
    );
}

struct LightWrap<'a> {
    camera: &'a mut [u8],
    background: &'a [u8],
    mask: &'a Mask,
    threshold: f32,
    xs: &'a [Places],
    ys: &'a [(usize, usize, f32)],
    width: usize,
}

impl Work for LightWrap<'_> {
    #[inline(always)]
    fn work<L: Lanes>(self, lanes: L) {
        let width = self.width;
        let mut pair = Pair::new(width);
        let rows = self.camera.chunks_exact_mut(width * 4).zip(self.background.chunks_exact(width * 4));
        for ((line, back), (top, bottom, weight)) in rows.zip(self.ys) {
            let rows = pair.hold([*top, *bottom], |row, line| {
                stretch(lanes, &self.mask.values[row * self.mask.width..][..self.mask.width], self.xs, line);
            });
            let (eights, rest) = line.as_chunks_mut::<4>().0.as_chunks_mut::<8>();
            let (backs, back) = back.as_chunks::<4>().0.as_chunks::<8>();
            let mut at = 0;
            for (eight, back) in eights.iter_mut().zip(backs) {
                wrap(lanes, eight, back, rows, at, *weight, self.threshold);
                at += 8;
            }
            if !rest.is_empty() {
                let (mut eight, mut behind) = ([[0; 4]; 8], [[0; 4]; 8]);
                eight[..rest.len()].copy_from_slice(rest);
                behind[..rest.len()].copy_from_slice(back);
                wrap(lanes, &mut eight, &behind, rows, at, *weight, self.threshold);
                rest.copy_from_slice(&eight[..rest.len()]);
            }
        }
    }
}

/// Eight pixels of [`light_wrap`], by the mask between two rows at `at`.
#[inline(always)]
fn wrap<L: Lanes>(
    lanes: L,
    camera: &mut [[u8; 4]; 8],
    background: &[[u8; 4]; 8],
    [top, bottom]: [&[f32]; 2],
    at: usize,
    weight: f32,
    threshold: f32,
) {
    let (near, far) = (lanes.set(1.0 - weight), lanes.set(weight));
    let person = lanes.mix(lanes.load_at(top, at), lanes.load_at(bottom, at), near, far);
    let person = lanes.or_zero(person, lanes.set(threshold));
    let person = lanes.min(lanes.set(1.0), lanes.max(lanes.set(0.0), person));
    let mut colours = lanes.colours(camera);
    let background = lanes.colours(background);
    for (colour, back) in colours.iter_mut().zip(background) {
        *colour = lanes.add(back, lanes.mul(lanes.sub(*colour, back), person));
    }
    lanes.put_colours(colours, camera);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lanes::tests::both_ways;
    use crate::webp::tests::Random;

    fn full(width: usize, height: usize, values: Vec<f32>) -> Mask {
        Mask {
            width,
            height,
            values,
        }
    }

    fn flat(width: usize, height: usize, rgb: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        out
    }

    #[test]
    fn certain_values_ignore_the_previous_mask_and_uncertain_ones_follow_it() {
        let mut current = vec![0.0, 1.0, 0.5];
        smooth_with_previous(&mut current, &[1.0, 0.0, 1.0], SMOOTHING_RATIO);
        assert!(current[0] < 0.01 && current[1] > 0.99, "{current:?}");
        // p = 0.5 is fully uncertain: 0.5 + (1 - 0.5) * 0.95.
        assert!((current[2] - 0.975).abs() < 1e-5, "{current:?}");
    }

    #[test]
    fn light_wrap_mixes_by_the_mask_and_honours_the_threshold() {
        let mut camera = flat(4, 1, [200, 100, 0]);
        let room = flat(4, 1, [0, 100, 200]);
        light_wrap(
            &mut camera,
            4,
            1,
            &room,
            &full(4, 1, vec![1.0, 0.0, 0.5, 0.2]),
            0.0,
        );
        assert_eq!(&camera[0..4], &[200, 100, 0, 255]);
        assert_eq!(&camera[4..8], &[0, 100, 200, 255]);
        assert_eq!(&camera[8..12], &[100, 100, 100, 255]);
        let mut camera = flat(1, 1, [200, 100, 0]);
        light_wrap(
            &mut camera,
            1,
            1,
            &flat(1, 1, [0, 100, 200]),
            &full(1, 1, vec![0.2]),
            0.3,
        );
        assert_eq!(&camera[0..3], &[0, 100, 200]);
    }

    #[test]
    fn a_hard_mask_edge_is_feathered_on_upsampling() {
        let mask = Mask {
            width: 4,
            height: 1,
            values: vec![1.0, 1.0, 0.0, 0.0],
        };
        let mut full = Vec::new();
        upsample(&mask, 16, 4, &mut full);
        let row = &full[..16];
        assert_eq!(row[0], 1.0);
        assert_eq!(row[15], 0.0);
        let between = row.iter().filter(|v| **v > 0.01 && **v < 0.99).count();
        assert!(between >= 3, "a soft edge several pixels wide: {row:?}");
        assert!(row.windows(2).all(|w| w[0] >= w[1]), "monotonic: {row:?}");
        // The bilateral filters keep the edge but smooth noise inside a region.
        let mut noisy = Mask {
            width: 8,
            height: 1,
            values: vec![0.9, 1.0, 0.95, 1.0, 0.0, 0.05, 0.0, 0.1],
        };
        bilateral(&mut noisy, 2.0, 0.3);
        assert!(
            noisy.values[..4].iter().all(|v| *v > 0.85)
                && noisy.values[4..].iter().all(|v| *v < 0.15),
            "{noisy:?}"
        );
    }

    #[test]
    fn blur_smooths_the_room_without_the_person_bleeding_into_it() {
        let (w, h) = (64, 32);
        // A white person on the left half, a black and grey striped room on the right.
        let mut frame = flat(w, h, [0, 0, 0]);
        let mut mask = vec![0.0; w * h];
        for y in 0..h {
            for x in 0..w {
                let p = (y * w + x) * 4;
                if x < w / 2 {
                    frame[p..p + 3].copy_from_slice(&[255, 255, 255]);
                    mask[y * w + x] = 1.0;
                } else if (x / 2) % 2 == 0 {
                    frame[p..p + 3].copy_from_slice(&[128, 128, 128]);
                }
            }
        }
        let mut buffers = BlurBuffers::default();
        let mut room = Vec::new();
        blur(
            &frame,
            w,
            h,
            &full(w, h, mask.clone()),
            BLUR_ITERATIONS,
            &mut buffers,
            &mut room,
        );
        let right: Vec<u8> = (w / 2 + 6..w - 6).map(|x| room[(16 * w + x) * 4]).collect();
        // Two-pixel stripes of 0 and 128 become a smooth ramp (the clamped frame edge darkens the far end).
        let ripple = right.windows(2).map(|p| p[0].abs_diff(p[1])).max().unwrap();
        assert!(ripple < 4, "stripes are blurred away: {right:?}");
        let mean = right.iter().map(|v| f32::from(*v)).sum::<f32>() / right.len() as f32;
        assert!(
            (mean - 64.0).abs() < 16.0,
            "the room keeps its own brightness, no white from the person: {mean}"
        );
        // Without the mask the white side bleeds in.
        let mut leaky = Vec::new();
        blur(
            &frame,
            w,
            h,
            &full(w, h, vec![0.0; w * h]),
            BLUR_ITERATIONS,
            &mut buffers,
            &mut leaky,
        );
        let edge = |pic: &[u8]| pic[(16 * w + w / 2 + 2) * 4];
        assert!(
            edge(&leaky) > edge(&room) + 20,
            "{} vs {}",
            edge(&leaky),
            edge(&room)
        );
    }

    #[test]
    fn a_uniform_room_stays_uniform() {
        let frame = flat(40, 30, [10, 120, 230]);
        let mut room = Vec::new();
        blur(
            &frame,
            40,
            30,
            &full(40, 30, vec![0.0; 1200]),
            BLUR_ITERATIONS,
            &mut BlurBuffers::default(),
            &mut room,
        );
        assert!(room.chunks_exact(4).all(|p| p == [10, 120, 230, 255]));
    }

    #[test]
    fn cover_fills_and_centres() {
        // Red, green, blue side by side covering a square: only the middle (green) shows, at its own scale.
        let mut source = flat(3, 1, [255, 0, 0]);
        source[4..7].copy_from_slice(&[0, 255, 0]);
        source[8..11].copy_from_slice(&[0, 0, 255]);
        assert_eq!(cover(&source, 3, 1, 1, 1), vec![0, 255, 0, 255]);
        // Stacked the other way, a wide frame shows the middle row.
        assert_eq!(cover(&source, 1, 3, 1, 1), vec![0, 255, 0, 255]);
        // A frame of another shape is filled entirely.
        let out = cover(&flat(4, 1, [7, 8, 9]), 4, 1, 3, 5);
        assert_eq!(out.len(), 60);
        assert!(out.chunks_exact(4).all(|p| p == [7, 8, 9, 255]));
    }

    #[test]
    fn the_model_input_is_the_frame_stretched_to_0_1() {
        let frame = flat(8, 6, [255, 0, 51]);
        let mut input = Vec::new();
        model_input(&frame, 8, 6, 4, 4, &mut input);
        assert_eq!(input.len(), 48);
        assert!(input.chunks_exact(3).all(|p| p == [1.0, 0.0, 0.2]));
    }

    /// The blur as one pass after the other on one thread, the way it was written first: the banded version must give
    /// the same picture.
    fn reference_blur(rgba: &[u8], width: usize, height: usize, mask: &Mask) -> Vec<u8> {
        let (sw, sh) = (width.div_ceil(BLUR_SCALE), height.div_ceil(BLUR_SCALE));
        let mut color = vec![[0.0f32; 3]; sw * sh];
        let mut small = vec![0.0f32; sw * sh];
        let (mask_xs, mask_ys) = (axis(mask.width, sw), axis(mask.height, sh));
        for (line, y) in small.chunks_exact_mut(sw).zip(mask_ys) {
            sample_row(mask, y, &mask_xs, line);
        }
        for y in 0..sh {
            for x in 0..sw {
                let (mut sum, mut n) = ([0.0f32; 3], 0.0);
                for yy in y * BLUR_SCALE..((y + 1) * BLUR_SCALE).min(height) {
                    for xx in x * BLUR_SCALE..((x + 1) * BLUR_SCALE).min(width) {
                        for c in 0..3 {
                            sum[c] += f32::from(rgba[(yy * width + xx) * 4 + c]);
                        }
                        n += 1.0;
                    }
                }
                color[y * sw + x] = [sum[0] / n, sum[1] / n, sum[2] / n];
            }
        }
        for pass in 0..2 * BLUR_ITERATIONS {
            let step = (BLUR_ITERATIONS - pass / 2 + 1) as f32 / BLUR_SCALE as f32;
            let horizontal = pass % 2 == 0;
            let mut out = vec![[0.0f32; 3]; sw * sh];
            for y in 0..sh as isize {
                for x in 0..sw as isize {
                    let center = color[(y * sw as isize + x) as usize];
                    let mut sum = center.map(|v| v * WEIGHT_0);
                    for tap in taps(step) {
                        let index = |d: isize| -> usize {
                            if horizontal {
                                (y * sw as isize + (x + d).clamp(0, sw as isize - 1)) as usize
                            } else {
                                ((y + d).clamp(0, sh as isize - 1) * sw as isize + x) as usize
                            }
                        };
                        let (a, b) = (index(tap.base), index(tap.base + 1));
                        let person = small[a] * (1.0 - tap.frac) + small[b] * tap.frac;
                        for c in 0..3 {
                            let sample = color[a][c] * (1.0 - tap.frac) + color[b][c] * tap.frac;
                            sum[c] += (sample + (center[c] - sample) * person) * tap.weight;
                        }
                    }
                    out[(y * sw as isize + x) as usize] = sum;
                }
            }
            color = out;
        }
        let mut room = vec![255u8; width * height * 4];
        let (xs, ys) = (axis(sw, width), axis(sh, height));
        for y in 0..height {
            let (y0, y1, ty) = ys[y];
            for x in 0..width {
                let (x0, x1, tx) = xs[x];
                for c in 0..3 {
                    let at = |yy: usize, xx: usize| color[yy * sw + xx][c];
                    let top = at(y0, x0) * (1.0 - tx) + at(y0, x1) * tx;
                    let bottom = at(y1, x0) * (1.0 - tx) + at(y1, x1) * tx;
                    room[(y * width + x) * 4 + c] =
                        (top * (1.0 - ty) + bottom * ty).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        room
    }

    /// Values that are certain, all but certain, or anything between.
    fn random_mask(random: &mut Random, width: usize, height: usize) -> Mask {
        let kind = random.below(3);
        let mut value = 0.0f32;
        let values = (0..width * height).map(|_| {
            if kind == 0 || random.below(9) == 0 {
                value = random.below(1001) as f32 / 1000.0;
            } else if random.below(5) == 0 {
                value = [0.0, 1.0, 1e-12, 0.999_999][random.below(4)];
            }
            value
        });
        full(width, height, values.collect())
    }

    #[test]
    fn every_step_gives_what_it_gives_pixel_by_pixel() {
        let mut random = Random(9);
        for round in 0..60 {
            let (w, h) = (1 + random.below(90), 1 + random.below(60));
            let (mw, mh) = (1 + random.below(50), 1 + random.below(40));
            let mask = random_mask(&mut random, mw, mh);
            let camera = random.bytes(w * h * 4);
            let (sw, sh) = (1 + random.below(120), 1 + random.below(80));
            let source = random.bytes(sw * sh * 4);
            let (room, covered) = (reference_blur(&camera, w, h, &mask), reference_cover(&source, sw, sh, w, h));
            let threshold = [0.0, 0.3][round % 2];
            let wrapped = reference_light_wrap(&camera, w, h, &covered, &mask, threshold);
            let (space, color) = [(2.0, 0.3), (0.6, 0.3), (10.0, 0.1)][round % 3];
            let filtered = reference_bilateral(&mask, space, color);
            both_ways(|| {
                let mut out = Vec::new();
                blur(&camera, w, h, &mask, BLUR_ITERATIONS, &mut BlurBuffers::default(), &mut out);
                assert!(out == room, "blur {w}x{h}, mask {mw}x{mh}");
                assert!(cover(&source, sw, sh, w, h) == covered, "cover {sw}x{sh} to {w}x{h}");
                let mut out = camera.clone();
                light_wrap(&mut out, w, h, &covered, &mask, threshold);
                assert!(out == wrapped, "light wrap {w}x{h}, mask {mw}x{mh}");
                let mut out = mask.clone();
                bilateral(&mut out, space, color);
                let same = out.values.iter().zip(&filtered).all(|(a, b)| a.to_bits() == b.to_bits());
                assert!(same, "bilateral {mw}x{mh}");
            });
        }
    }

    fn reference_cover(source: &[u8], sw: usize, sh: usize, width: usize, height: usize) -> Vec<u8> {
        let scale = (width as f32 / sw as f32).max(height as f32 / sh as f32);
        let place = |at: usize, from: usize, to: usize| {
            let offset = (from as f32 * scale - to as f32) / 2.0;
            let f = (((at as f32 + 0.5 + offset) / scale) - 0.5).clamp(0.0, (from - 1) as f32);
            (f.floor() as usize, (f.floor() as usize + 1).min(from - 1), f - f.floor())
        };
        let mut out = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let ((x0, x1, tx), (y0, y1, ty)) = (place(x, sw, width), place(y, sh, height));
                for c in 0..3 {
                    let at = |yy: usize, xx: usize| f32::from(source[(yy * sw + xx) * 4 + c]);
                    let top = at(y0, x0) * (1.0 - tx) + at(y0, x1) * tx;
                    let bottom = at(y1, x0) * (1.0 - tx) + at(y1, x1) * tx;
                    out.push((top * (1.0 - ty) + bottom * ty).round() as u8);
                }
                out.push(255);
            }
        }
        out
    }

    fn reference_light_wrap(
        camera: &[u8],
        width: usize,
        height: usize,
        background: &[u8],
        mask: &Mask,
        threshold: f32,
    ) -> Vec<u8> {
        let (xs, ys) = (axis(mask.width, width), axis(mask.height, height));
        let mut weights = vec![0.0; width * height];
        for (line, y) in weights.chunks_exact_mut(width).zip(ys) {
            sample_row(mask, y, &xs, line);
        }
        let mut out = camera.to_vec();
        for ((pixel, back), weight) in out.chunks_exact_mut(4).zip(background.chunks_exact(4)).zip(weights) {
            let weight = if weight >= threshold { weight.clamp(0.0, 1.0) } else { 0.0 };
            for c in 0..3 {
                let (front, back) = (f32::from(pixel[c]), f32::from(back[c]));
                pixel[c] = (back + (front - back) * weight).round().clamp(0.0, 255.0) as u8;
            }
            pixel[3] = 255;
        }
        out
    }

    fn reference_bilateral(mask: &Mask, sigma_space: f32, sigma_color: f32) -> Vec<f32> {
        let radius = (2.0 * sigma_space).ceil() as isize;
        let color = 1.0 / (2.0 * sigma_color * sigma_color);
        let (w, h) = (mask.width as isize, mask.height as isize);
        let mut values = mask.values.clone();
        for (dx, dy) in [(1, 0), (0, 1)] {
            let at = |x: isize, y: isize| values[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize];
            let filtered = (0..w * h).map(|i| {
                let (x, y) = (i % w, i / w);
                let (mut sum, mut total) = (0.0, 0.0);
                for d in -radius..=radius {
                    let diff = at(x + d * dx, y + d * dy) - at(x, y);
                    let space = (-((d * d) as f32) / (2.0 * sigma_space * sigma_space)).exp();
                    let weight = space * (-diff * diff * color).exp();
                    sum += at(x + d * dx, y + d * dy) * weight;
                    total += weight;
                }
                sum / total
            });
            values = filtered.collect();
        }
        values
    }

    #[test]
    fn bench_blur_banded_against_pass_by_pass_at_640x480() {
        let (w, h) = (640, 480);
        let frame: Vec<u8> = (0..w * h * 4).map(|i| ((i * 37) % 251) as u8).collect();
        let model_mask = Mask {
            width: 256,
            height: 256,
            values: (0..256 * 256)
                .map(|i| if (i % 256) < 128 { 1.0 } else { 0.0 })
                .collect(),
        };
        let started = std::time::Instant::now();
        for _ in 0..3 {
            reference_blur(&frame, w, h, &model_mask);
        }
        let before = started.elapsed().as_secs_f64() * 1000.0 / 3.0;
        let mut buffers = BlurBuffers::default();
        let mut room = Vec::new();
        blur(
            &frame,
            w,
            h,
            &model_mask,
            BLUR_ITERATIONS,
            &mut buffers,
            &mut room,
        );
        let started = std::time::Instant::now();
        for _ in 0..10 {
            blur(
                &frame,
                w,
                h,
                &model_mask,
                BLUR_ITERATIONS,
                &mut buffers,
                &mut room,
            );
        }
        let after = started.elapsed().as_secs_f64() * 1000.0 / 10.0;
        eprintln!(
            "blur at 640x480: {before:.2} ms pass by pass on one thread, {after:.2} ms banded"
        );
    }
}
