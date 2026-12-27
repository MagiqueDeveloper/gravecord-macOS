//! Noise suppression for the microphone: the DPDFNet2 48 kHz network (<https://github.com/ceva-ip/DPDFNet>) on
//! 10 ms blocks of 48 kHz sound. It takes keyboards, fans and rooms out of a voice at any microphone level, so it
//! needs no gain before it.

pub mod layers;
mod net;
pub mod recursive;
#[cfg(target_arch = "x86_64")]
mod wide;

use net::{BINS, Net, State};
use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// Samples per block.
pub const BLOCK: usize = 480;
const WINDOW: usize = 2 * BLOCK;
/// Samples from a sound going in to the same sound coming out: half a window, and four hops the network looks ahead.
pub const DELAY: usize = 5 * BLOCK;

static WEIGHTS: &[u8] = include_bytes!("../model/dpdfnet2_48khz_hr.bin");

/// The network, shared by every [`Denoiser`] alive and freed with the last one (10 MB).
fn network() -> Arc<Net> {
    static LOADED: Mutex<Weak<Net>> = Mutex::new(Weak::new());
    let mut loaded = LOADED.lock().unwrap_or_else(PoisonError::into_inner);
    loaded.upgrade().unwrap_or_else(|| {
        let net = Arc::new(Net::read(WEIGHTS));
        *loaded = Arc::downgrade(&net);
        net
    })
}

/// One microphone's noise suppressor.
pub struct Denoiser {
    net: Arc<Net>,
    state: State,
    /// The block before, for the window's first half.
    before: [f32; BLOCK],
    /// The second half of the last window out, waiting for the next one's first.
    tail: [f32; BLOCK],
    window: [f32; WINDOW],
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    time: Vec<f32>,
    spectrum: Vec<Complex32>,
    scratch: Vec<Complex32>,
    fast: bool,
}

impl Default for Denoiser {
    fn default() -> Self {
        Self::new()
    }
}

impl Denoiser {
    pub fn new() -> Self {
        let net = network();
        let mut planner = RealFftPlanner::new();
        let forward = planner.plan_fft_forward(WINDOW);
        let inverse = planner.plan_fft_inverse(WINDOW);
        let scratch = forward.get_scratch_len().max(inverse.get_scratch_len());
        // The Vorbis window the model was trained with.
        let window = std::array::from_fn(|n| {
            let quarter = std::f32::consts::FRAC_PI_2;
            let rise = (quarter * (n as f32 + 0.5) / BLOCK as f32).sin();
            (quarter * rise * rise).sin()
        });
        Self {
            state: State::new(&net),
            net,
            before: [0.0; BLOCK],
            tail: [0.0; BLOCK],
            window,
            forward,
            inverse,
            time: vec![0.0; WINDOW],
            spectrum: vec![Complex32::ZERO; BINS],
            scratch: vec![Complex32::ZERO; scratch],
            #[cfg(target_arch = "x86_64")]
            fast: is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma"),
            #[cfg(not(target_arch = "x86_64"))]
            fast: false,
        }
    }

    /// Forgets everything heard, after a gap in the microphone.
    pub fn reset(&mut self) {
        self.state = State::new(&self.net);
        self.before = [0.0; BLOCK];
        self.tail = [0.0; BLOCK];
    }

    /// The next block in place: the noise taken out of the sound [`DELAY`] samples before. Gives back the share of
    /// the sound's energy the network kept as speech, two hops after it was heard.
    pub fn process(&mut self, block: &mut [f32; BLOCK]) -> f32 {
        self.time[..BLOCK].copy_from_slice(&self.before);
        self.time[BLOCK..].copy_from_slice(block);
        self.before = *block;
        for (sample, weight) in self.time.iter_mut().zip(&self.window) {
            *sample *= weight;
        }
        // Both transforms only fail on slices of the wrong length.
        let _ = self.forward.process_with_scratch(
            &mut self.time,
            &mut self.spectrum,
            &mut self.scratch,
        );
        let kept = self.hop();
        // A real signal's first and last bins have no imaginary part.
        self.spectrum[0].im = 0.0;
        self.spectrum[BINS - 1].im = 0.0;
        let _ = self.inverse.process_with_scratch(
            &mut self.spectrum,
            &mut self.time,
            &mut self.scratch,
        );
        let scale = 1.0 / WINDOW as f32;
        for (sample, weight) in self.time.iter_mut().zip(&self.window) {
            *sample *= weight * scale;
        }
        let (head, tail) = self.time.split_at(BLOCK);
        for ((out, head), before) in block.iter_mut().zip(head).zip(&self.tail) {
            *out = head + before;
        }
        self.tail.copy_from_slice(tail);
        if !kept.is_finite() || block.iter().any(|sample| !sample.is_finite()) {
            self.reset();
            *block = [0.0; BLOCK];
            return 0.0;
        }
        kept
    }

    fn hop(&mut self) -> f32 {
        #[cfg(target_arch = "x86_64")]
        if self.fast {
            #[target_feature(enable = "avx2,fma")]
            fn avx2(net: &Net, state: &mut State, spectrum: &mut [Complex32]) -> f32 {
                net.hop::<true>(state, spectrum)
            }
            // SAFETY: `fast` is only set on a processor with AVX2 and FMA.
            return unsafe { avx2(&self.net, &mut self.state, &mut self.spectrum) };
        }
        self.net.hop::<false>(&mut self.state, &mut self.spectrum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speech-like harmonics that come and go, over hiss.
    fn sound(blocks: usize) -> Vec<[f32; BLOCK]> {
        let mut seed = 7u32;
        (0..blocks)
            .map(|block| {
                std::array::from_fn(|n| {
                    let t = (block * BLOCK + n) as f32 / 48_000.0;
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let hiss = (seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
                    let on = (t * 3.0).sin().max(0.0);
                    let voice: f32 = (1..20)
                        .map(|h| (t * 140.0 * h as f32 * std::f32::consts::TAU).sin() / h as f32)
                        .sum();
                    0.05 * on * voice + 0.01 * hiss
                })
            })
            .collect()
    }

    /// The two builds of the network answer alike.
    #[test]
    fn the_plain_build_and_the_fast_one_agree() {
        let (mut plain, mut fast) = (Denoiser::new(), Denoiser::new());
        if !fast.fast {
            return;
        }
        plain.fast = false;
        for mut block in sound(60) {
            let mut other = block;
            plain.process(&mut block);
            fast.process(&mut other);
            for (a, b) in block.iter().zip(&other) {
                assert!((a - b).abs() < 1e-4, "{a} against {b}");
            }
        }
    }

    #[test]
    fn a_broken_sample_is_forgotten() {
        let mut denoiser = Denoiser::new();
        let mut broken = [f32::NAN; BLOCK];
        denoiser.process(&mut broken);
        assert_eq!(broken, [0.0; BLOCK]);
        for mut block in sound(30) {
            denoiser.process(&mut block);
            assert!(block.iter().all(|sample| sample.is_finite()));
        }
    }

    /// The time a block takes, talking and long after the microphone went dead (values that fade out for ever must not
    /// slow the processor down).
    #[test]
    #[ignore = "measurement"]
    fn cost() {
        for fast in [false, true] {
            let mut denoiser = Denoiser::new();
            denoiser.fast &= fast;
            let mut run = |what: &str, blocks: Vec<[f32; BLOCK]>| {
                let mut took: Vec<_> = blocks
                    .into_iter()
                    .map(|mut block| {
                        let at = std::time::Instant::now();
                        denoiser.process(&mut block);
                        at.elapsed().as_micros()
                    })
                    .collect();
                took.sort();
                let n = took.len();
                println!("fast {fast}, {what}: median {} us, 99 % {} us", took[n / 2], took[n * 99 / 100]);
            };
            run("sound", sound(500));
            run("just silent", vec![[0.0; BLOCK]; 500]);
            run("silent for long", vec![[0.0; BLOCK]; 5000]);
        }
    }

    /// Runs `DENOISE_IN` (raw f32, 48 kHz) into `DENOISE_OUT` and prints the time each block took.
    #[test]
    #[ignore = "measurement; needs DENOISE_IN and DENOISE_OUT"]
    fn file() {
        let bytes = std::fs::read(std::env::var("DENOISE_IN").unwrap()).unwrap();
        let samples: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        for fast in [false, true] {
            let started = std::time::Instant::now();
            let mut denoiser = Denoiser::new();
            println!("loaded in {:?}", started.elapsed());
            denoiser.fast &= fast;
            let mut took = Vec::new();
            let mut out = Vec::new();
            for block in samples.as_chunks::<BLOCK>().0 {
                let mut block = *block;
                let at = std::time::Instant::now();
                denoiser.process(&mut block);
                took.push(at.elapsed().as_micros());
                out.extend(block.iter().flat_map(|s| s.to_le_bytes()));
            }
            took.sort();
            let n = took.len();
            println!(
                "fast {fast}: median {} us, 99 % {} us, longest {} us",
                took[n / 2],
                took[n * 99 / 100],
                took[n - 1]
            );
            std::fs::write(std::env::var("DENOISE_OUT").unwrap(), out).unwrap();
        }
    }
}
