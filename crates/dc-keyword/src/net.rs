//! The network, one chunk (320 ms) at a time: 45 frames of [`crate::sound`] in, 32 of them new, and eight rows of 320
//! values out, one for each 40 ms, which [`crate::search`] reads tokens from.
//!
//! After the ONNX graph the model is published as (a streaming Zipformer2 of `k2-fsa/icefall`, Apache-2.0): a stack
//! of convolutions makes 16 rows of 128 values from the chunk, then six layers with a memory of the past run over
//! them, each at its own pace (every row, the mean of two, four, eight, four and two).

use dc_denoise::layers::{Linear, Reader, madd, sigmoid, tanh};

/// Bands of a frame of sound.
pub const BANDS: usize = 80;
/// Frames a chunk looks at, and how many of them are new.
pub const LOOK: usize = 45;
pub const STEP: usize = 32;
/// Values in a row out, and rows a chunk makes.
pub const OUT: usize = 320;
pub const ROWS: usize = 8;

/// Values in a row inside the network.
const D: usize = 128;
/// Rows of a chunk inside the network.
const T: usize = 16;
/// Rows of the past the first layer remembers.
const PAST: usize = 64;
/// Bands left after the convolutions.
const NARROW: usize = 19;
/// Values each attention head compares, keeps of a row, and compares of the distance.
const KEY: usize = 32;
const VALUE: usize = 12;
const PLACE: usize = 4;
/// Values of the attention with a gate.
const GATED: usize = 96;

/// Rows a mean covers, heads, and half the convolution's kernel of each layer.
const LAYERS: [(usize, usize, usize); 6] = [
    (1, 4, 15),
    (2, 4, 15),
    (4, 4, 7),
    (8, 8, 7),
    (4, 4, 7),
    (2, 4, 15),
];

type Row = [f32; D];

fn row(r: &mut Reader) -> Row {
    let values = r.take(D);
    std::array::from_fn(|n| values[n])
}

fn rows(r: &mut Reader, count: usize) -> Vec<Row> {
    (0..count).map(|_| row(r)).collect()
}

pub struct Net {
    conv: (Linear<16>, Linear<16>, Linear<16>),
    /// A kernel of 7 rows by 7 bands, each channel by itself.
    wide: Vec<Row>,
    wide_bias: Row,
    widen: Linear<16>,
    narrow: Linear<16>,
    flatten: Linear<16>,
    norm: Norm,
    layers: Vec<Layer>,
    halve: Vec<f32>,
    out: Linear<16>,
}

impl Net {
    pub fn read(r: &mut Reader) -> Self {
        Self {
            conv: (
                Linear::read(r, 9, 8),
                Linear::read(r, 72, 32),
                Linear::read(r, 288, D),
            ),
            wide: rows(r, 49),
            wide_bias: row(r),
            widen: Linear::read(r, D, 3 * D),
            narrow: Linear::read(r, 3 * D, D),
            flatten: Linear::read(r, NARROW * D, D),
            norm: Norm::read(r),
            layers: LAYERS
                .iter()
                .map(|&(every, heads, half)| Layer::read(r, every, heads, half))
                .collect(),
            halve: r.take(2),
            out: Linear::read(r, D, OUT),
        }
    }

    /// The next chunk. `joined` says its first 13 frames are the last 13 of the chunk before.
    #[inline(always)]
    pub fn run<const F: bool>(
        &self,
        state: &mut State,
        frames: &[f32],
        joined: bool,
        out: &mut [f32],
    ) {
        let mut x = [[0.0; D]; T];
        self.look::<F>(state, frames, joined, &mut x);
        for (layer, memory) in self.layers.iter().zip(&mut state.memories) {
            layer.run::<F>(&mut x, memory, state.heard, &mut state.scratch);
        }
        state.heard = (state.heard + T).min(PAST);
        let mut means = [[0.0; D]; ROWS];
        for (mean, two) in means.iter_mut().zip(x.as_chunks::<2>().0) {
            for (n, mean) in mean.iter_mut().enumerate() {
                *mean = madd::<F>(self.halve[0], two[0][n], self.halve[1] * two[1][n]);
            }
        }
        self.out.map::<F>(means.as_flattened(), out);
    }

    /// The convolutions. A joined chunk's first three rows were made with the chunk before.
    #[inline(always)]
    fn look<const F: bool>(
        &self,
        state: &mut State,
        frames: &[f32],
        joined: bool,
        x: &mut [Row; T],
    ) {
        let State {
            first,
            second,
            looked,
            ..
        } = state;
        let skip = if joined { 3 } else { 0 };
        let frames = frames.as_chunks::<BANDS>().0;
        // 43 rows of 80 bands, 8 channels.
        for (at, out) in first
            .as_chunks_mut::<{ BANDS * 8 }>()
            .0
            .iter_mut()
            .enumerate()
        {
            if at < 2 * skip {
                continue;
            }
            let mut near = [[0.0; 9]; BANDS];
            for (band, near) in near.iter_mut().enumerate() {
                for (near, frame) in near.as_chunks_mut::<3>().0.iter_mut().zip(&frames[at..]) {
                    near[0] = if band == 0 { 0.0 } else { frame[band - 1] };
                    near[1] = frame[band];
                    near[2] = frame.get(band + 1).copied().unwrap_or(0.0);
                }
            }
            self.conv.0.map::<F>(near.as_flattened(), out);
            swoosh_r::<F>(out);
        }
        // 21 rows of 39 bands, 32 channels.
        let first = first.as_chunks::<{ BANDS * 8 }>().0;
        for (at, out) in second
            .as_chunks_mut::<{ 39 * 32 }>()
            .0
            .iter_mut()
            .enumerate()
        {
            if at < skip {
                continue;
            }
            let mut near = [[0.0; 72]; 39];
            for (band, near) in near.iter_mut().enumerate() {
                for (near, row) in near
                    .as_chunks_mut::<24>()
                    .0
                    .iter_mut()
                    .zip(&first[2 * at..])
                {
                    near.copy_from_slice(&row[band * 16..][..24]);
                }
            }
            self.conv.1.map::<F>(near.as_flattened(), out);
            swoosh_r::<F>(out);
        }
        // 19 rows of 19 bands, 128 channels, after three rows of the chunk before.
        let second = second.as_chunks::<{ 39 * 32 }>().0;
        for (at, out) in looked[3..].iter_mut().enumerate().skip(skip) {
            let mut near = [[0.0; 288]; NARROW];
            for (band, near) in near.iter_mut().enumerate() {
                for (near, row) in near.as_chunks_mut::<96>().0.iter_mut().zip(&second[at..]) {
                    near.copy_from_slice(&row[band * 64..][..96]);
                }
            }
            let out = out.as_flattened_mut();
            self.conv.2.map::<F>(near.as_flattened(), out);
            swoosh_r::<F>(out);
        }
        let mut sums = [[0.0; D]; NARROW];
        let mut wider = [0.0; 3 * D * NARROW];
        let mut flat = [[[0.0; D]; NARROW]; T];
        for (at, flat) in flat.iter_mut().enumerate() {
            for (band, sum) in sums.iter_mut().enumerate() {
                *sum = self.wide_bias;
                for (kernel, row) in self.wide.as_chunks::<7>().0.iter().zip(&looked[at..]) {
                    for (n, kernel) in kernel.iter().enumerate() {
                        if let Some(value) = (band + n).checked_sub(3).and_then(|n| row.get(n)) {
                            add_each::<F>(kernel, value, sum);
                        }
                    }
                }
            }
            self.widen.map::<F>(sums.as_flattened(), &mut wider);
            swoosh_l::<F>(&mut wider);
            self.narrow.map::<F>(&wider, flat.as_flattened_mut());
            for (flat, looked) in flat.iter_mut().zip(&looked[at + 3]) {
                add(looked, flat);
            }
        }
        self.flatten
            .map::<F>(flat.as_flattened().as_flattened(), x.as_flattened_mut());
        for x in x {
            self.norm.apply::<F>(x);
        }
        // The next chunk's three rows of the past, and the three it shares with this one.
        looked.copy_within(T.., 0);
    }
}

/// What the network remembers between chunks, and its scratch space.
pub struct State {
    /// Rows heard since the start, up to [`PAST`].
    heard: usize,
    memories: Vec<Memory>,
    first: Vec<f32>,
    second: Vec<f32>,
    looked: Vec<[Row; NARROW]>,
    scratch: Scratch,
}

impl State {
    pub fn new() -> Self {
        Self {
            heard: 0,
            memories: LAYERS
                .iter()
                .map(|&(every, heads, half)| {
                    let (now, past) = (T / every, PAST / every);
                    Memory {
                        keys: vec![0.0; (past + now) * heads * KEY],
                        gated: vec![0.0; (past + now) * GATED],
                        values: std::array::from_fn(|_| vec![0.0; (past + now) * heads * VALUE]),
                        sounds: std::array::from_fn(|_| vec![[0.0; D]; half + now]),
                    }
                })
                .collect(),
            first: vec![0.0; 43 * BANDS * 8],
            second: vec![0.0; 21 * 39 * 32],
            looked: vec![[[0.0; D]; NARROW]; 22],
            scratch: Scratch {
                attention: vec![0.0; 8 * T * (PAST + T)],
                wide: vec![0.0; T * 8 * (2 * KEY + PLACE)],
            },
        }
    }
}

struct Scratch {
    attention: Vec<f32>,
    wide: Vec<f32>,
}

/// One layer's past, oldest first, with room for the rows of now behind it.
struct Memory {
    keys: Vec<f32>,
    gated: Vec<f32>,
    values: [Vec<f32>; 2],
    sounds: [Vec<Row>; 2],
}

struct Layer {
    /// Rows a mean covers, rows it leaves of a chunk, and of the past.
    every: usize,
    now: usize,
    past: usize,
    heads: usize,
    /// The share of each row in the mean.
    shares: Vec<f32>,
    compare: Linear<16>,
    /// What each head makes of a distance, farthest ahead first.
    distances: Vec<f32>,
    feed: [(Linear<16>, Linear<16>); 3],
    gated: (Linear<16>, Linear<16>),
    values: [(Linear<16>, Linear<16>); 2],
    sounds: [Convolution; 2],
    middle: Row,
    norm: Norm,
    bypass: Row,
    combine: Option<Row>,
}

impl Layer {
    fn read(r: &mut Reader, every: usize, heads: usize, half: usize) -> Self {
        let (now, past) = (T / every, PAST / every);
        // In the order of the file (`model/convert.py` prints it).
        Self {
            every,
            now,
            past,
            heads,
            shares: if every == 1 { vec![1.0] } else { r.take(every) },
            compare: Linear::read(r, D, heads * (2 * KEY + PLACE)),
            distances: r.take((past + 2 * now - 1) * heads * PLACE),
            feed: [144, 192, 240].map(|wide| (Linear::read(r, D, wide), Linear::read(r, wide, D))),
            gated: (Linear::read(r, D, 3 * GATED), Linear::read(r, GATED, D)),
            values: std::array::from_fn(|_| {
                (
                    Linear::read(r, D, heads * VALUE),
                    Linear::read(r, heads * VALUE, D),
                )
            }),
            sounds: std::array::from_fn(|_| Convolution::read(r, now, half)),
            middle: row(r),
            norm: Norm::read(r),
            bypass: row(r),
            combine: (every > 1).then(|| row(r)),
        }
    }

    #[inline(always)]
    fn run<const F: bool>(
        &self,
        all: &mut [Row; T],
        memory: &mut Memory,
        heard: usize,
        scratch: &mut Scratch,
    ) {
        let mut store = [[0.0; D]; T];
        let x = &mut store[..self.now];
        for (x, all) in x.iter_mut().zip(all.chunks_exact(self.every)) {
            for (&share, row) in self.shares.iter().zip(all) {
                for (x, value) in x.iter_mut().zip(row) {
                    *x = madd::<F>(share, *value, *x);
                }
            }
        }
        self.turn::<F>(x, memory, heard, scratch);
        let Some(combine) = &self.combine else {
            all.copy_from_slice(&store);
            return;
        };
        for (x, all) in x.iter().zip(all.chunks_exact_mut(self.every)) {
            for row in all {
                let mut after = *x;
                pass::<F>(row, combine, &mut after);
                *row = after;
            }
        }
    }

    #[inline(always)]
    fn turn<const F: bool>(
        &self,
        x: &mut [Row],
        memory: &mut Memory,
        heard: usize,
        scratch: &mut Scratch,
    ) {
        let mut before = [[0.0; D]; T];
        let before = &mut before[..self.now];
        before.copy_from_slice(x);
        self.attend::<F>(x, memory, heard, scratch);
        let attention = &scratch.attention;
        self.feed::<F>(0, x);
        self.gated::<F>(x, &mut memory.gated, attention);
        self.values::<F>(0, x, &mut memory.values[0], attention);
        self.sounds[0].add::<F>(x, &mut memory.sounds[0]);
        self.feed::<F>(1, x);
        for (before, x) in before.iter().zip(x.iter_mut()) {
            pass::<F>(before, &self.middle, x);
        }
        self.values::<F>(1, x, &mut memory.values[1], attention);
        self.sounds[1].add::<F>(x, &mut memory.sounds[1]);
        self.feed::<F>(2, x);
        for (before, x) in before.iter().zip(x.iter_mut()) {
            self.norm.apply::<F>(x);
            pass::<F>(before, &self.bypass, x);
        }
    }

    /// How much every row of now listens to each of the past and of now: `attention`, by head, then row.
    #[inline(always)]
    fn attend<const F: bool>(
        &self,
        x: &[Row],
        memory: &mut Memory,
        heard: usize,
        scratch: &mut Scratch,
    ) {
        let (heads, now, past) = (self.heads, self.now, self.past);
        let width = heads * (2 * KEY + PLACE);
        let wide = &mut scratch.wide[..now * width];
        self.compare.map::<F>(x.as_flattened(), wide);
        let mut asked = [0.0; T * 8 * (KEY + PLACE)];
        for (at, wide) in wide.chunks_exact(width).enumerate() {
            let (ask, rest) = wide.split_at(heads * KEY);
            let (key, place) = rest.split_at(heads * KEY);
            memory.keys[(past + at) * heads * KEY..][..heads * KEY].copy_from_slice(key);
            let asked = &mut asked[at * 8 * (KEY + PLACE)..];
            asked[..heads * KEY].copy_from_slice(ask);
            asked[8 * KEY..][..heads * PLACE].copy_from_slice(place);
        }
        // Rows from before the start count for nothing.
        let from = (PAST - heard) / self.every;
        let all = past + now;
        for head in 0..heads {
            for at in 0..now {
                let asked = &asked[at * 8 * (KEY + PLACE)..];
                let (ask, _) = asked[head * KEY..].as_chunks::<KEY>();
                let (place, _) = asked[8 * KEY + head * PLACE..].as_chunks::<PLACE>();
                let line = &mut scratch.attention[(head * now + at) * all..][..all];
                line[..from].fill(0.0);
                let mut most = f32::MIN;
                for (n, out) in line.iter_mut().enumerate().skip(from) {
                    let (key, _) = memory.keys[(n * heads + head) * KEY..].as_chunks::<KEY>();
                    let far = ((now - 1 - at + n) * heads + head) * PLACE;
                    let (far, _) = self.distances[far..].as_chunks::<PLACE>();
                    let mut sum = product::<F>(&ask[0], &key[0]);
                    for (place, far) in place[0].iter().zip(&far[0]) {
                        sum = madd::<F>(*place, *far, sum);
                    }
                    *out = sum;
                    most = most.max(sum);
                }
                let mut sum = 0.0;
                for value in &mut line[from..] {
                    *value = exp::<F>(*value - most);
                }
                for value in &line[from..] {
                    sum += value;
                }
                for value in &mut line[from..] {
                    *value /= sum;
                }
            }
        }
        memory.keys.copy_within(now * heads * KEY.., 0);
    }

    #[inline(always)]
    fn feed<const F: bool>(&self, which: usize, x: &mut [Row]) {
        let (widen, narrow) = &self.feed[which];
        let mut wide = [0.0; T * 240];
        let wide = &mut wide[..x.len() * [144, 192, 240][which]];
        widen.map::<F>(x.as_flattened(), wide);
        swoosh_l::<F>(wide);
        add_layer::<F>(narrow, wide, x);
    }

    /// The attention of the first head over rows with a gate before it and one after.
    #[inline(always)]
    fn gated<const F: bool>(&self, x: &mut [Row], memory: &mut [f32], attention: &[f32]) {
        let mut wide = [[[0.0; GATED]; 3]; T];
        let wide = &mut wide[..self.now];
        self.gated
            .0
            .map::<F>(x.as_flattened(), wide.as_flattened_mut().as_flattened_mut());
        let kept = memory[self.past * GATED..].as_chunks_mut::<GATED>().0;
        for ([gate, value, _], kept) in wide.iter().zip(kept) {
            for ((kept, value), gate) in kept.iter_mut().zip(value).zip(gate) {
                *kept = value * tanh::<F>(*gate);
            }
        }
        let all = self.past + self.now;
        let rows = memory.as_chunks::<GATED>().0;
        let mut sums = [[0.0; GATED]; T];
        let sums = &mut sums[..self.now];
        for ((sum, [_, _, after]), line) in
            sums.iter_mut().zip(wide).zip(attention.chunks_exact(all))
        {
            for (row, share) in rows.iter().zip(line) {
                for (sum, value) in sum.iter_mut().zip(row) {
                    *sum = madd::<F>(*share, *value, *sum);
                }
            }
            for (sum, after) in sum.iter_mut().zip(after) {
                *sum *= *after;
            }
        }
        add_layer::<F>(&self.gated.1, sums.as_flattened(), x);
        memory.copy_within(self.now * GATED.., 0);
    }

    #[inline(always)]
    fn values<const F: bool>(
        &self,
        which: usize,
        x: &mut [Row],
        memory: &mut [f32],
        attention: &[f32],
    ) {
        let (make, back) = &self.values[which];
        let wide = self.heads * VALUE;
        make.map::<F>(x.as_flattened(), &mut memory[self.past * wide..]);
        let all = self.past + self.now;
        let mut sums = [0.0; T * 8 * VALUE];
        let sums = &mut sums[..self.now * wide];
        for (at, sum) in sums.chunks_exact_mut(wide).enumerate() {
            for (head, sum) in sum.as_chunks_mut::<VALUE>().0.iter_mut().enumerate() {
                let line = &attention[(head * self.now + at) * all..][..all];
                for (row, share) in memory.chunks_exact(wide).zip(line) {
                    let (value, _) = row[head * VALUE..].as_chunks::<VALUE>();
                    for (sum, value) in sum.iter_mut().zip(&value[0]) {
                        *sum = madd::<F>(*share, *value, *sum);
                    }
                }
            }
        }
        add_layer::<F>(back, sums, x);
        memory.copy_within(self.now * wide.., 0);
    }
}

/// A gate, then each channel's own convolution: one kernel over the past and one over the chunk on both sides.
struct Convolution {
    half: usize,
    gate: Linear<16>,
    past: Vec<Row>,
    past_bias: Row,
    chunk: Vec<Row>,
    chunk_bias: Row,
    /// What makes up for the part of the chunk's kernel that hangs over its ends.
    edge: Vec<Row>,
    back: Linear<16>,
}

impl Convolution {
    fn read(r: &mut Reader, now: usize, half: usize) -> Self {
        Self {
            half,
            gate: Linear::read(r, D, 2 * D),
            past: rows(r, half + 1),
            past_bias: row(r),
            chunk: rows(r, 2 * half + 1),
            chunk_bias: row(r),
            edge: rows(r, now),
            back: Linear::read(r, D, D),
        }
    }

    #[inline(always)]
    fn add<const F: bool>(&self, x: &mut [Row], memory: &mut [Row]) {
        let half = self.half;
        let mut both = [[[0.0; D]; 2]; T];
        let both = &mut both[..x.len()];
        self.gate
            .map::<F>(x.as_flattened(), both.as_flattened_mut().as_flattened_mut());
        for ([value, gate], kept) in both.iter().zip(&mut memory[half..]) {
            *kept = std::array::from_fn(|n| value[n] * sigmoid::<F>(gate[n]));
        }
        let mut sums = [self.past_bias; T];
        let sums = &mut sums[..x.len()];
        for (at, sum) in sums.iter_mut().enumerate() {
            let mut chunk = self.chunk_bias;
            for (n, value) in memory[half..].iter().enumerate() {
                if let Some(kernel) = (half + n).checked_sub(at).and_then(|n| self.chunk.get(n)) {
                    add_each::<F>(kernel, value, &mut chunk);
                }
            }
            add_each::<F>(&chunk, &self.edge[at], sum);
            for (kernel, value) in self.past.iter().zip(&memory[at..]) {
                add_each::<F>(kernel, value, sum);
            }
            swoosh_r::<F>(sum);
        }
        add_layer::<F>(&self.back, sums.as_flattened(), x);
        memory.copy_within(memory.len() - half.., 0);
    }
}

/// Scales a row to the same loudness, measured around a point.
struct Norm {
    point: Row,
    scale: f32,
}

impl Norm {
    fn read(r: &mut Reader) -> Self {
        Self {
            point: row(r),
            scale: r.take(1)[0],
        }
    }

    #[inline(always)]
    fn apply<const F: bool>(&self, x: &mut Row) {
        let apart: Row = std::array::from_fn(|n| x[n] - self.point[n]);
        let scale = self.scale / (product::<F>(&apart, &apart) / D as f32).sqrt();
        for x in x {
            *x *= scale;
        }
    }
}

#[inline(always)]
fn add(from: &Row, to: &mut Row) {
    for (to, from) in to.iter_mut().zip(from) {
        *to += from;
    }
}

/// `sum += a * b`, channel by channel.
#[inline(always)]
fn add_each<const F: bool>(a: &Row, b: &Row, sum: &mut Row) {
    for ((sum, a), b) in sum.iter_mut().zip(a).zip(b) {
        *sum = madd::<F>(*a, *b, *sum);
    }
}

#[inline(always)]
fn add_layer<const F: bool>(layer: &Linear<16>, x: &[f32], y: &mut [Row]) {
    let mut sums = [[0.0; D]; T];
    let sums = &mut sums[..y.len()];
    layer.map::<F>(x, sums.as_flattened_mut());
    for (sum, y) in sums.iter().zip(y) {
        add(sum, y);
    }
}

/// `x` moved back towards `before`, each channel by its own share.
#[inline(always)]
fn pass<const F: bool>(before: &Row, share: &Row, x: &mut Row) {
    for ((x, before), share) in x.iter_mut().zip(before).zip(share) {
        *x = madd::<F>(*x - *before, *share, *before);
    }
}

#[inline(always)]
fn product<const F: bool>(a: &[f32], b: &[f32]) -> f32 {
    let mut sums = [0.0; 8];
    for (a, b) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        for n in 0..8 {
            sums[n] = madd::<F>(a[n], b[n], sums[n]);
        }
    }
    sums.iter().sum()
}

/// e to the power of `x`, for `x` up to 0, within a millionth.
#[inline(always)]
pub fn exp<const F: bool>(x: f32) -> f32 {
    /// Adding it leaves a value's whole number in the lowest bits.
    const WHOLE: f32 = 12_582_912.0;
    // Unlike `clamp`, this turns a NaN into a number.
    let x = x.max(-87.0);
    let whole = madd::<F>(x, std::f32::consts::LOG2_E, WHOLE);
    let n = whole - WHOLE;
    let r = madd::<F>(n, -0.693_359_4, x);
    let r = madd::<F>(n, 2.121_944_4e-4, r);
    let p = madd::<F>(r, 1.987_569_1e-4, 1.398_2e-3);
    let p = madd::<F>(r, p, 8.333_452e-3);
    let p = madd::<F>(r, p, 4.166_579_6e-2);
    let p = madd::<F>(r, p, 1.666_666_5e-1);
    let p = madd::<F>(r, p, 0.5);
    let p = madd::<F>(p, r * r, r) + 1.0;
    p * f32::from_bits(whole.to_bits().wrapping_add(127) << 23)
}

/// ln(1 + e^x).
#[inline(always)]
fn soft_plus<const F: bool>(x: f32) -> f32 {
    let e = exp::<F>(-x.abs());
    let s = e / (2.0 + e);
    let q = s * s;
    let p = madd::<F>(q, 1.0 / 13.0, 1.0 / 11.0);
    let p = madd::<F>(q, p, 1.0 / 9.0);
    let p = madd::<F>(q, p, 1.0 / 7.0);
    let p = madd::<F>(q, p, 1.0 / 5.0);
    let p = madd::<F>(q, p, 1.0 / 3.0);
    let p = madd::<F>(q, p, 1.0);
    madd::<F>(2.0 * s, p, x.max(0.0))
}

#[inline(always)]
fn swoosh_l<const F: bool>(x: &mut [f32]) {
    for x in x {
        *x = madd::<F>(*x, -0.08, soft_plus::<F>(*x - 4.0) - 0.035);
    }
}

#[inline(always)]
fn swoosh_r<const F: bool>(x: &mut [f32]) {
    for x in x {
        *x = madd::<F>(*x, -0.08, soft_plus::<F>(*x - 1.0) - 0.313_261_7);
    }
}
