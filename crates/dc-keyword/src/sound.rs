//! From the microphone's samples to the network's frames: 16 kHz, then every 10 ms the loudness of 80 bands of 25 ms
//! of sound, as the model was trained on (Kaldi's `fbank`).

use crate::net::BANDS;
use realfft::num_complex::Complex32;
use realfft::{RealFftPlanner, RealToComplex};
use std::sync::Arc;

pub const RATE: usize = 16_000;
/// Samples from one frame to the next, and in one.
pub const HOP: usize = 160;
pub const FRAME: usize = 400;
const FFT: usize = 512;

/// Brings any other rate to [`RATE`]: a low pass filter read at the places of the new samples.
pub struct Resampler {
    /// New samples in `down` old ones, before both are divided by what they share.
    up: usize,
    down: usize,
    /// The filter for each of the `up` places a new sample can have between two old ones.
    filters: Vec<Vec<f32>>,
    heard: Vec<f32>,
    /// Where the next sample is: an old sample, and a place after it.
    at: usize,
    place: usize,
}

impl Resampler {
    pub fn new(rate: usize) -> Self {
        let (mut a, mut b) = (rate, RATE);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let (up, down) = (RATE / a, rate / a);
        // The cut is just under half the lower rate; the filter reaches at least 16 of its periods to both sides, in
        // whole registers of 8.
        let cut = 0.94 * (RATE.min(rate) as f64 / rate as f64);
        let reach = ((16.0 / cut).ceil() as usize).next_multiple_of(4);
        let filters = (0..up)
            .map(|place| {
                let filter: Vec<f64> = (0..2 * reach)
                    .map(|n| {
                        let t = n as f64 + 1.0 - reach as f64 - place as f64 / up as f64;
                        let x = std::f64::consts::PI * cut * t;
                        let wave = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                        let turn = (std::f64::consts::FRAC_PI_2 * t / reach as f64).cos();
                        wave * turn * turn
                    })
                    .collect();
                let sum: f64 = filter.iter().sum();
                filter.iter().map(|value| (value / sum) as f32).collect()
            })
            .collect();
        Self {
            up,
            down,
            filters,
            heard: vec![0.0; reach],
            at: 0,
            place: 0,
        }
    }

    pub fn push(&mut self, samples: &[f32], out: &mut Vec<f32>) {
        if self.up == self.down {
            out.extend_from_slice(samples);
            return;
        }
        self.heard.extend_from_slice(samples);
        let length = self.filters[0].len();
        while let Some(near) = self.heard.get(self.at..self.at + length) {
            let mut sums = [0.0; 8];
            let filter = self.filters[self.place].as_chunks::<8>().0;
            for (near, filter) in near.as_chunks::<8>().0.iter().zip(filter) {
                for n in 0..8 {
                    sums[n] += near[n] * filter[n];
                }
            }
            out.push(sums.iter().sum());
            self.place += self.down;
            self.at += self.place / self.up;
            self.place %= self.up;
        }
        let gone = self.at.min(self.heard.len());
        self.heard.drain(..gone);
        self.at -= gone;
    }
}

pub struct Bands {
    window: Vec<f32>,
    /// The first bin of each band, and the share of it and the next ones.
    bands: Vec<(usize, Vec<f32>)>,
    fft: Arc<dyn RealToComplex<f32>>,
    time: Vec<f32>,
    spectrum: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Bands {
    pub fn new() -> Self {
        let mel = |hertz: f64| 1127.0 * (1.0 + hertz / 700.0).ln();
        let (low, high) = (mel(20.0), mel(7600.0));
        let width = (high - low) / (BANDS + 1) as f64;
        let bands = (0..BANDS)
            .map(|band| {
                let middle = low + (band + 1) as f64 * width;
                let shares: Vec<f32> = (0..FFT / 2)
                    .map(|bin| {
                        let at = mel(bin as f64 * RATE as f64 / FFT as f64);
                        (1.0 - (at - middle).abs() / width).max(0.0) as f32
                    })
                    .collect();
                let first = shares.iter().position(|&share| share > 0.0).unwrap_or(0);
                let count = shares.iter().filter(|&&share| share > 0.0).count();
                (first, shares[first..first + count].to_vec())
            })
            .collect();
        let fft = RealFftPlanner::new().plan_fft_forward(FFT);
        Self {
            // Kaldi's "povey" window.
            window: (0..FRAME)
                .map(|n| {
                    let turn = std::f64::consts::TAU * n as f64 / (FRAME - 1) as f64;
                    (0.5 - 0.5 * turn.cos()).powf(0.85) as f32
                })
                .collect(),
            bands,
            time: vec![0.0; FFT],
            spectrum: vec![Complex32::ZERO; FFT / 2 + 1],
            scratch: vec![Complex32::ZERO; fft.get_scratch_len()],
            fft,
        }
    }

    /// The bands of [`FRAME`] samples.
    pub fn frame(&mut self, sound: &[f32], out: &mut [f32]) {
        let mean = sound.iter().sum::<f32>() / FRAME as f32;
        let mut before = sound[0] - mean;
        for ((time, sound), weight) in self.time.iter_mut().zip(sound).zip(&self.window) {
            let now = sound - mean;
            *time = (now - 0.97 * before) * weight;
            before = now;
        }
        self.time[FRAME..].fill(0.0);
        // It only fails on slices of the wrong length.
        let _ =
            self.fft
                .process_with_scratch(&mut self.time, &mut self.spectrum, &mut self.scratch);
        for ((first, shares), out) in self.bands.iter().zip(out) {
            let powers = self.spectrum[*first..].iter().zip(shares);
            let sum: f32 = powers.map(|(bin, share)| bin.norm_sqr() * share).sum();
            *out = sum.max(f32::EPSILON).ln();
        }
    }
}
