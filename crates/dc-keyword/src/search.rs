//! Finds the phrases in what the network makes of the sound. The network's last part, the joiner, gives each token's
//! probability from a row of the sound and the two tokens before it. Every place in every spelling of the phrases
//! keeps how much less likely its best path through the sound is than the best path that says anything at all: a
//! number that starts at 0 and only falls. A phrase was said when its end is reached with more than [`LIMIT`] left.

use crate::net::OUT;
use dc_denoise::layers::{Linear, Reader, tanh};

const TOKENS: usize = 500;
/// How much less likely than any other speech a phrase may be (natural logarithm). On five hours of read speech, also
/// played a tenth slower and faster, the first false alarm comes at 18.
const LIMIT: f32 = 16.0;

pub struct Phrases {
    joiner: Linear<64>,
    /// What the model's decoder answers for the two tokens before each place. The first is the start.
    places: Vec<[f32; OUT]>,
    /// From a place to a place, by a token.
    arcs: Vec<[usize; 3]>,
    ends: Vec<usize>,
    limit: f32,
}

impl Phrases {
    pub fn read(r: &mut Reader) -> Self {
        let joiner = Linear::read(r, OUT, TOKENS);
        let mut whole = |count| r.take(count).into_iter().map(|n| n as usize);
        let counts: Vec<usize> = whole(3).collect();
        let places = r.take(counts[0] * OUT).as_chunks::<OUT>().0.to_vec();
        let mut whole = |count| r.take(count).into_iter().map(|n| n as usize);
        let arcs: Vec<usize> = whole(counts[1] * 3).collect();
        let ends = whole(counts[2]).collect();
        Self {
            joiner,
            places,
            arcs: arcs.as_chunks::<3>().0.to_vec(),
            ends,
            limit: LIMIT,
        }
    }

    pub fn start(&self) -> Vec<f32> {
        let mut left = vec![-self.limit; self.places.len()];
        left[0] = 0.0;
        left
    }

    /// Takes the next row. Whether a phrase ended with it.
    #[inline(always)]
    pub fn step<const F: bool>(&self, left: &mut [f32], row: &[f32]) -> bool {
        let mut after = [-self.limit; 128];
        let mut both = [0.0; OUT];
        let mut tokens = [0.0; TOKENS];
        let mut best = 0.0;
        for (place, answer) in self.places.iter().enumerate() {
            // The rest can no longer come back over the limit.
            if left[place] <= -self.limit {
                continue;
            }
            for ((both, row), answer) in both.iter_mut().zip(row).zip(answer) {
                *both = tanh::<F>(row + answer);
            }
            self.joiner.apply::<F>(&both, &mut tokens);
            let most = tokens.iter().copied().fold(f32::MIN, f32::max);
            let mut sum = 0.0;
            for token in &tokens {
                sum += crate::net::exp::<F>(token - most);
            }
            let whole = most + sum.ln();
            if place == 0 {
                best = most - whole;
            }
            let score = |token: usize| left[place] + (tokens[token] - whole - best).min(0.0);
            // No token in this row.
            after[place] = after[place].max(score(0));
            for &[_, to, token] in self.arcs.iter().filter(|arc| arc[0] == place) {
                after[to] = after[to].max(score(token));
            }
        }
        left.copy_from_slice(&after[..left.len()]);
        left[0] = 0.0;
        self.ends.iter().any(|&end| left[end] > -self.limit)
    }

    #[cfg(test)]
    pub fn answer(&self, place: usize) -> &[f32] {
        &self.places[place]
    }

    #[cfg(test)]
    pub fn arcs(&self) -> &[[usize; 3]] {
        &self.arcs
    }

    #[cfg(test)]
    pub fn ends(&self) -> &[usize] {
        &self.ends
    }

    #[cfg(test)]
    pub fn set_limit(&mut self, limit: f32) {
        self.limit = limit;
    }

    /// The best end's score, for measurements.
    #[cfg(test)]
    pub fn best(&self, left: &[f32]) -> f32 {
        self.ends
            .iter()
            .map(|&end| left[end])
            .fold(-self.limit, f32::max)
    }
}
