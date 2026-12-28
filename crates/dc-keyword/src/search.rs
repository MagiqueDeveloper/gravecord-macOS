//! Finds the phrases in what the network makes of the sound. The network's last part, the joiner, gives each token's
//! probability from a row of the sound and the two tokens before it. Every place in every spelling of the phrases
//! keeps how much less likely its best path through the sound is than the best path that says anything at all: a
//! number that starts at 0 and only falls. A phrase was said when its end is reached with more than -[`LIMIT`] left.
//!
//! The sum alone is not enough: a name said well leaves nearly the whole limit for a "clip that" nobody said. So the
//! command has a limit of its own, however well the name was said, and so has each of its tokens.

use crate::net::OUT;
use dc_denoise::layers::{Linear, Reader, tanh};

const TOKENS: usize = 500;
/// How much less likely than any other speech a phrase may be (natural logarithm). With the limits below, 16 hours of
/// read speech give no false alarm at 24 either, but from 21 on "please clip that", without the name, gets through.
const LIMIT: f32 = 20.0;
/// The same for the command alone: "clip that" after the whole name, and after "grave", where nothing shows that the
/// "cord" was not taken for the "clip".
const COMMAND: f32 = 7.0;
const SHORT: f32 = 5.0;
/// The same for one token of the command. "Click that" has only one that does not fit.
const TOKEN: f32 = 4.5;

pub struct Phrases {
    joiner: Linear<64>,
    /// What the model's decoder answers for the two tokens before each place. The first is the start.
    places: Vec<[f32; OUT]>,
    /// From a place to a place, by a token. The last number is what the token belongs to: 0 the name, 1 the command's
    /// beginning after the whole name, 2 its beginning after "grave" alone, 3 the rest of the command.
    arcs: Vec<[usize; 4]>,
    ends: Vec<usize>,
}

impl Phrases {
    pub fn read(r: &mut Reader) -> Self {
        let joiner = Linear::read(r, OUT, TOKENS);
        let mut whole = |count| r.take(count).into_iter().map(|n| n as usize);
        let counts: Vec<usize> = whole(3).collect();
        let places = r.take(counts[0] * OUT).as_chunks::<OUT>().0.to_vec();
        let mut whole = |count| r.take(count).into_iter().map(|n| n as usize);
        let arcs: Vec<usize> = whole(counts[1] * 4).collect();
        let ends = whole(counts[2]).collect();
        Self {
            joiner,
            places,
            arcs: arcs.as_chunks::<4>().0.to_vec(),
            ends,
        }
    }

    pub fn start(&self) -> Vec<f32> {
        let mut left = vec![-LIMIT; self.places.len()];
        left[0] = 0.0;
        left
    }

    /// Takes the next row. Whether a phrase ended with it.
    #[inline(always)]
    pub fn step<const F: bool>(&self, left: &mut [f32], row: &[f32]) -> bool {
        let mut after = [-LIMIT; 128];
        let mut tokens = [0.0; TOKENS];
        let mut best = 0.0;
        for place in 0..self.places.len() {
            // The rest can no longer come back over the limit.
            if left[place] <= -LIMIT {
                continue;
            }
            let (most, whole) = self.likely::<F>(place, row, &mut tokens);
            if place == 0 {
                best = most - whole;
            }
            let lost = |token: usize| (whole + best - tokens[token]).max(0.0);
            // No token in this row.
            after[place] = after[place].max(left[place] - lost(0));
            for &[_, to, token, part] in self.arcs.iter().filter(|arc| arc[0] == place) {
                let lost = lost(token);
                if part > 0 && lost > TOKEN {
                    continue;
                }
                let left = match part {
                    1 => left[place].min(COMMAND - LIMIT),
                    2 => left[place].min(SHORT - LIMIT),
                    _ => left[place],
                };
                after[to] = after[to].max(left - lost);
            }
        }
        left.copy_from_slice(&after[..left.len()]);
        left[0] = 0.0;
        self.ends.iter().any(|&end| left[end] > -LIMIT)
    }

    /// How likely each token is after the two before `place`, as logarithms: the highest of them, and what to take from
    /// each so that they add up to one.
    #[inline(always)]
    fn likely<const F: bool>(&self, place: usize, row: &[f32], tokens: &mut [f32]) -> (f32, f32) {
        let mut both = [0.0; OUT];
        for ((both, row), answer) in both.iter_mut().zip(row).zip(&self.places[place]) {
            *both = tanh::<F>(row + answer);
        }
        self.joiner.apply::<F>(&both, tokens);
        let most = tokens.iter().copied().fold(f32::MIN, f32::max);
        let mut sum = 0.0;
        for token in tokens {
            sum += crate::net::exp::<F>(*token - most);
        }
        (most, most + sum.ln())
    }

    /// What a path loses with `token` from `place` in this row.
    #[cfg(test)]
    pub fn lost(&self, row: &[f32], place: usize, token: usize) -> f32 {
        let mut tokens = [0.0; TOKENS];
        let (most, whole) = self.likely::<false>(0, row, &mut tokens);
        let best = most - whole;
        let (_, whole) = self.likely::<false>(place, row, &mut tokens);
        (whole + best - tokens[token]).max(0.0)
    }

    #[cfg(test)]
    pub fn answer(&self, place: usize) -> &[f32] {
        &self.places[place]
    }

    #[cfg(test)]
    pub fn arcs(&self) -> &[[usize; 4]] {
        &self.arcs
    }

    #[cfg(test)]
    pub fn ends(&self) -> &[usize] {
        &self.ends
    }
}
