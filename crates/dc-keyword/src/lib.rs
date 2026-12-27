//! Hears "gravecord, clip that" (also "grave clip that" and "gravecord, clip it") in the microphone's sound, on this
//! computer, with the keyword spotting model `sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01`
//! (<https://github.com/k2-fsa/sherpa-onnx>) run by this crate's own code.

mod net;
mod search;
mod sound;

use dc_denoise::layers::Reader;
use net::{BANDS, LOOK, Net, OUT, ROWS, STEP, State};
use search::Phrases;
use sound::{Bands, FRAME, HOP, Resampler};

static MODEL: &[u8] = include_bytes!("../model/clip_that.bin");

/// Samples a chunk looks at.
const SOUND: usize = (LOOK - 1) * HOP + FRAME;
/// The energy of a 20 ms piece at -60 dBFS: with nothing louder in it, a chunk is silence.
const QUIET: f32 = 320.0 * 1e-6;
/// Chunks of silence the network still hears after speech, so that it writes the last word.
const LINGER: u32 = 2;
/// Rows (40 ms) after a phrase in which another one does not count: five seconds.
const PAUSE: usize = 125;

/// Listens for the phrases. Holds the model (13 MB) while it lives.
pub struct Spotter {
    net: Net,
    phrases: Phrases,
    state: State,
    resampler: Resampler,
    bands: Bands,
    /// 16 kHz sound from the first frame of the next chunk on.
    sound: Vec<f32>,
    frames: Vec<f32>,
    rows: Vec<f32>,
    /// How much of its limit each place in the phrases has left.
    left: Vec<f32>,
    /// Chunks of silence so far.
    silent: u32,
    /// The network heard the chunk before.
    joined: bool,
    /// Rows still to pass before a phrase counts again.
    pause: usize,
    fast: bool,
}

impl Spotter {
    /// For mono sound with `rate` samples a second.
    pub fn new(rate: u32) -> Self {
        let r = &mut Reader(MODEL);
        let net = Net::read(r);
        let phrases = Phrases::read(r);
        assert!(r.0.is_empty(), "the model file is longer than the network");
        Self {
            net,
            state: State::new(),
            left: phrases.start(),
            phrases,
            resampler: Resampler::new(rate.max(1) as usize),
            bands: Bands::new(),
            // The first frame's middle is 5 ms into the sound.
            sound: vec![0.0; (FRAME - HOP) / 2],
            frames: vec![0.0; LOOK * BANDS],
            rows: vec![0.0; ROWS * OUT],
            silent: LINGER,
            joined: false,
            pause: 0,
            #[cfg(target_arch = "x86_64")]
            fast: is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma"),
            #[cfg(not(target_arch = "x86_64"))]
            fast: false,
        }
    }

    /// Takes the microphone's next samples. Whether a phrase ended in them, at most once in five seconds.
    pub fn hear(&mut self, samples: &[f32]) -> bool {
        self.resampler.push(samples, &mut self.sound);
        let mut hit = false;
        while self.sound.len() >= SOUND {
            hit |= self.chunk();
            self.sound.drain(..STEP * HOP);
        }
        hit
    }

    fn chunk(&mut self) -> bool {
        self.listen() && self.search()
    }

    /// Runs the network over the next chunk, unless it is silence.
    fn listen(&mut self) -> bool {
        let sound = &self.sound[..SOUND];
        let loud = |piece: &[f32]| piece.iter().map(|s| s * s).sum::<f32>() > QUIET;
        self.silent = if sound.chunks(2 * HOP).any(loud) {
            0
        } else {
            self.silent.saturating_add(1)
        };
        if self.silent > LINGER {
            self.forget();
            self.pause = self.pause.saturating_sub(ROWS);
            return false;
        }
        let known = if self.joined { LOOK - STEP } else { 0 };
        self.frames.copy_within(STEP * BANDS.., 0);
        let frames = self.frames.as_chunks_mut::<BANDS>().0;
        for (n, frame) in frames.iter_mut().enumerate().skip(known) {
            self.bands.frame(&sound[n * HOP..][..FRAME], frame);
        }
        self.run();
        if self.rows.iter().any(|value| !value.is_finite()) {
            // A broken sample must not stay in the network's memory.
            self.state = State::new();
            self.forget();
            return false;
        }
        self.joined = true;
        true
    }

    /// The next chunk does not follow the last one the network heard.
    fn forget(&mut self) {
        if self.joined {
            self.left = self.phrases.start();
        }
        self.joined = false;
    }

    fn run(&mut self) {
        #[cfg(target_arch = "x86_64")]
        if self.fast {
            #[target_feature(enable = "avx2,fma")]
            fn avx2(net: &Net, state: &mut State, frames: &[f32], joined: bool, rows: &mut [f32]) {
                net.run::<true>(state, frames, joined, rows);
            }
            // SAFETY: `fast` is only set on a processor with AVX2 and FMA.
            unsafe {
                avx2(
                    &self.net,
                    &mut self.state,
                    &self.frames,
                    self.joined,
                    &mut self.rows,
                );
            }
            return;
        }
        self.net
            .run::<false>(&mut self.state, &self.frames, self.joined, &mut self.rows);
    }

    fn step(&mut self, row: usize) -> bool {
        let row = &self.rows[row * OUT..][..OUT];
        #[cfg(target_arch = "x86_64")]
        if self.fast {
            #[target_feature(enable = "avx2,fma")]
            fn avx2(phrases: &Phrases, left: &mut [f32], row: &[f32]) -> bool {
                phrases.step::<true>(left, row)
            }
            // SAFETY: `fast` is only set on a processor with AVX2 and FMA.
            return unsafe { avx2(&self.phrases, &mut self.left, row) };
        }
        self.phrases.step::<false>(&mut self.left, row)
    }

    fn search(&mut self) -> bool {
        let mut hit = false;
        for row in 0..ROWS {
            let said = self.step(row);
            if self.pause > 0 {
                self.pause -= 1;
            } else if said {
                hit = true;
                self.pause = PAUSE;
            }
            if said {
                self.left = self.phrases.start();
            }
        }
        hit
    }
}

#[cfg(test)]
mod tests;
