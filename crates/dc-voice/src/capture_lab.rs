//! Offline bench of the whole send chain as the audio worker runs it (`audio.rs` `run`): the speakers' frame to the
//! echo canceller, then the microphone frame through echo cancellation, noise suppression, gain control and the voice
//! gate (`process_frame`). The talker is recorded speech (`tests/fixtures/speech.ogg`) at several microphone
//! levels, optionally trailing off by 15 dB towards the end of every sentence, with and without background noise and
//! keyboard-like clicks, and optionally with someone talking on the far end (through headphones, or leaking back in
//! from speakers).
//!
//! Per 20 ms frame of the clean speech it measures what a listener gets: the level of what the gate lets out, the
//! chain's gain against the microphone, how much of each phrase's start the gate cut, frames inside a phrase where the
//! gate closed (the voice drops to silence mid-sentence), frames where the processors alone took the voice more than
//! [`DIP_DB`] below the chain's usual gain, and how often the gate opened on noise alone. Numbers are printed with
//! `cargo test -p dc-voice capture_lab::report -- --include-ignored --nocapture --test-threads=1`.
#![allow(clippy::needless_range_loop)]
use crate::Frame;
use crate::gate::{Gate, Tuning};
use crate::level_lab::{scaled, speech};
use crate::process::{ProcessingPrefs, Suppression};
use crate::speech_lab::{FRAME, ready_processor, talker};

/// A voiced frame whose output falls this far below the chain's median gain is a dip.
pub(crate) const DIP_DB: f64 = 10.0;
/// Frames of the clean speech within this many dB of its loudest frame are voiced.
const VOICED_DB: f64 = 35.0;
/// Gaps between voiced frames up to this many frames (300 ms) are inside a phrase.
const PHRASE_GAP: usize = 15;
/// Frames after a phrase (600 ms) not counted as noise alone: any hold may still be open there.
const AFTER_PHRASE: usize = 30;
/// Frames of warm-up (gain control settling, the denoiser's first seconds) left out of every figure.
const WARMUP_FRAMES: usize = 150;

/// A deterministic generator in `-0.5..0.5`.
struct Lcg(u32);
impl Lcg {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as f32 / (1u32 << 24) as f32 - 0.5
    }
}

fn power(samples: &[f32]) -> f64 {
    samples
        .iter()
        .map(|s| f64::from(*s) * f64::from(*s))
        .sum::<f64>()
        / samples.len().max(1) as f64
}

fn db(power: f64) -> f64 {
    10.0 * power.max(1e-20).log10()
}

/// Room-like background noise (white through a gentle low-pass, as a fan or a computer sounds) at `level` dBFS RMS.
pub(crate) fn background(len: usize, level: f64, seed: u32) -> Vec<f32> {
    let mut rng = Lcg(seed);
    let mut low = 0.0f32;
    let raw: Vec<f32> = (0..len)
        .map(|_| {
            let white = rng.next();
            low = 0.97 * low + 0.03 * white;
            low * 4.0 + white * 0.3
        })
        .collect();
    let factor = 10f64.powf((level - db(power(&raw))) / 20.0) as f32;
    raw.into_iter().map(|s| s * factor).collect()
}

/// Keyboard-like clicks: a 4 ms decaying burst every 170 ms, peaking near -20 dBFS.
fn clicks(len: usize, seed: u32) -> Vec<f32> {
    let mut rng = Lcg(seed);
    let mut out = vec![0.0f32; len];
    let mut at = 2_000;
    while at + 192 < len {
        for n in 0..192 {
            out[at + n] = rng.next() * 0.2 * (-(n as f32) / 40.0).exp();
        }
        at += 8_160 + (rng.next() * 2_000.0) as usize;
    }
    out
}

/// The microphone settings of one run.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Chain {
    pub suppression: Suppression,
    pub agc: bool,
    pub echo: bool,
}

impl Chain {
    pub(crate) const DEFAULTS: Chain = Chain {
        suppression: Suppression::Dpdfnet,
        agc: true,
        echo: true,
    };
    pub(crate) fn prefs(self) -> ProcessingPrefs {
        let prefs = ProcessingPrefs::new();
        prefs.set_suppression(self.suppression);
        prefs.set_automatic_gain_control(self.agc);
        prefs.set_echo_cancellation(self.echo);
        prefs.set_auto_threshold(true);
        prefs.set_advanced_voice_activity(true);
        prefs
    }
}

/// Who talks on the far end, and how much of it the microphone hears again.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Far {
    Nobody,
    /// Through headphones: the echo canceller gets the reference, the microphone hears none of it.
    Headphones,
    /// Through speakers: 40 ms later and 10 dB down in the microphone.
    Speakers,
}

/// The talker's microphone and what is measured against it.
pub(crate) struct Scene {
    /// The speech alone, as the microphone hears it.
    pub clean: Vec<f32>,
    /// What the microphone hears.
    pub mic: Vec<f32>,
    /// What the speakers play.
    pub far: Vec<f32>,
}

/// The recorded speech at `level` dBFS (active RMS) for `seconds`; every sentence trailing off by 15 dB when
/// `tails`; background noise at `noise` dBFS; clicks; and the far end.
pub(crate) fn scene(
    level: f64,
    tails: bool,
    noise: Option<f64>,
    with_clicks: bool,
    far: Far,
    seconds: f32,
) -> Scene {
    // 3.4 s of talk then 1.6 s of pause, over and over: the pauses are where noise alone is heard.
    let (talk, pause) = (163_200, 76_800);
    let voice = scaled(&speech(seconds), level);
    let total = (seconds * 48_000.0) as usize;
    let mut clean = Vec::with_capacity(total);
    let mut from = 0;
    while clean.len() < total {
        let take = talk.min(voice.len() - from);
        let start = clean.len();
        clean.extend_from_slice(&voice[from..from + take]);
        if tails {
            // The sentence trails off: 15 dB down by its end.
            for (n, sample) in clean[start..].iter_mut().enumerate() {
                *sample *= 10f32.powf(-15.0 / 20.0 * n as f32 / take as f32);
            }
        }
        from = (from + take) % voice.len();
        clean.resize(clean.len() + pause, 0.0);
    }
    clean.truncate(total);
    let len = clean.len();
    let far_voice = match far {
        Far::Nobody => vec![0.0; len],
        Far::Headphones | Far::Speakers => talker(seconds, 205.0, 0.1, 17).0,
    };
    let mut rng = Lcg(3);
    let mut mic: Vec<f32> = clean.iter().map(|s| s + rng.next() * 0.000_06).collect();
    if let Some(noise) = noise {
        for (sample, n) in mic.iter_mut().zip(background(len, noise, 17)) {
            *sample += n;
        }
    }
    if with_clicks {
        for (sample, c) in mic.iter_mut().zip(clicks(len, 29)) {
            *sample += c;
        }
    }
    if let Far::Speakers = far {
        for n in 1_920..len {
            mic[n] += far_voice[n - 1_920] * 0.316;
        }
    }
    Scene {
        clean,
        mic,
        far: far_voice,
    }
}

/// A very quiet microphone as a call log shows one (speech RMS per five seconds between -42 and -60 dBFS, the room
/// near -78 dBFS): the recorded speech in sentences trailing off, each sentence at its own level between -45 and
/// -60 dBFS, from the first frame of the call.
pub(crate) fn quiet_call_scene(seconds: f32) -> Scene {
    sentences_scene(
        seconds,
        &[
            -48.0, -55.0, -60.0, -50.0, -57.0, -45.0, -52.0, -59.0, -47.0, -54.0, -58.0, -46.0,
        ],
    )
}

/// The recorded speech in sentences trailing off, sentence `n` at `levels[n]` dBFS (repeating), the room at
/// -78 dBFS.
fn sentences_scene(seconds: f32, levels: &[f32]) -> Scene {
    let mut base = scene(-50.0, true, None, false, Far::Nobody, seconds);
    let period = 163_200 + 76_800;
    for (n, sample) in base.clean.iter_mut().enumerate() {
        let level = levels[(n / period) % levels.len()];
        *sample *= 10f32.powf((level + 50.0) / 20.0);
    }
    let len = base.clean.len();
    let room = background(len, -78.0, 23);
    let mut rng = Lcg(3);
    base.mic = base
        .clean
        .iter()
        .zip(&room)
        .map(|(s, n)| s + n + rng.next() * 0.000_06)
        .collect();
    base
}

/// What came out of one run, after the warm-up.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Outcome {
    /// Active level of the microphone over voiced frames, dBFS.
    pub input_db: f64,
    /// Level of what the gate let out over the voiced frames it let out, dBFS.
    pub sent_db: f64,
    /// Median gain of the chain (before the gate) over voiced frames, dB.
    pub gain_db: f64,
    /// Share of the frames inside phrases that the gate let out.
    pub open_share: f64,
    /// Times the gate closed inside a phrase (after it had opened in it): the voice dropped out mid-sentence.
    pub gate_drops: usize,
    /// Of those, the ones that cut voice within 20 dB of the loudest and 6 dB clear of the noise.
    pub strong_drops: usize,
    /// Mean of how long each phrase waited for the gate to open, ms.
    pub onset_ms: f64,
    /// Voiced frames within 20 dB of the loudest, let out, that the processors took more than [`DIP_DB`] below the
    /// median gain, as a share; and the runs of them.
    pub dip_share: f64,
    pub dips: usize,
    /// Voiced frames the processors left more than [`DIP_DB`] above the chain's usual gain (a level jump up).
    pub surges: usize,
    /// Share of frames with no speech near (noise, clicks, the far end's echo) that the gate let out.
    pub noise_open: f64,
    /// What the processors left of the noise alone (before the gate), against the microphone, dB.
    pub noise_left_db: f64,
    /// Level of what the gate let out over voiced frames in the first five seconds (the call's start), dBFS.
    pub first_db: f64,
    /// The sent level per five seconds (as the call's tally counts it) after the first five: lowest, highest.
    pub window_low_db: f64,
    pub window_high_db: f64,
}

impl Outcome {
    /// How far the sent level per five seconds wandered after the call's start, dB.
    pub(crate) fn spread_db(&self) -> f64 {
        self.window_high_db - self.window_low_db
    }
}

/// Runs the scene through the worker's chain, the gate tuned by `tuning`.
pub(crate) fn run(scene: &Scene, chain: Chain, far: Far, tuning: Tuning) -> Outcome {
    let prefs = chain.prefs();
    let mut processor = ready_processor(&prefs);
    processor.reset();
    let mut gate = Gate::with_tuning(tuning);
    let frames = scene.mic.len() / FRAME;
    let mut output = Vec::with_capacity(frames * FRAME);
    let mut open = Vec::with_capacity(frames);
    for f in 0..frames {
        let span = f * FRAME..(f + 1) * FRAME;
        if !matches!(far, Far::Nobody) {
            let reference: Frame = scene.far[span.clone()].try_into().unwrap();
            processor.render(&reference, &prefs);
        }
        let mut frame: Frame = scene.mic[span].try_into().unwrap();
        open.push(crate::audio::process_frame(
            &mut frame,
            &mut processor,
            &mut gate,
            &prefs,
        ));
        output.extend_from_slice(&frame);
    }
    measure(&scene.clean, &scene.mic, &output, &open)
}

/// The processing delay in samples: where the output's 10 ms envelope best follows the clean speech's (up to 100 ms).
fn lag(clean: &[f32], output: &[f32]) -> usize {
    let env = |s: &[f32]| -> Vec<f64> { s.chunks(480).map(|b| power(b).sqrt()).collect() };
    let (a, b) = (env(clean), env(output));
    let best = (0..10)
        .max_by(|&x, &y| {
            let score = |lag: usize| -> f64 {
                let n = a.len().min(b.len().saturating_sub(lag));
                let dot: f64 = (0..n).map(|i| a[i] * b[i + lag]).sum();
                let norm: f64 = (0..n).map(|i| b[i + lag] * b[i + lag]).sum();
                dot / norm.sqrt().max(1e-12)
            };
            score(x).total_cmp(&score(y))
        })
        .unwrap_or(0);
    best * 480
}

pub(crate) fn measure(
    clean: &[f32],
    mic: &[f32],
    output: &[f32],
    open: &[bool],
) -> Outcome {
    let lag = lag(clean, output);
    let frames = (output.len().saturating_sub(lag) / FRAME).min(clean.len() / FRAME);
    let clean_db: Vec<f64> = (0..frames)
        .map(|f| db(power(&clean[f * FRAME..(f + 1) * FRAME])))
        .collect();
    let loudest = clean_db.iter().copied().fold(f64::MIN, f64::max);
    let voiced: Vec<bool> = clean_db.iter().map(|d| *d > loudest - VOICED_DB).collect();
    // Inside a phrase: a voiced frame, or a gap between two voiced frames no more than `PHRASE_GAP` apart. A phrase
    // starts at a voiced frame after a longer gap.
    let mut phrase = vec![false; frames];
    let mut starts = Vec::new();
    let mut last: Option<usize> = None;
    for f in 0..frames {
        if !voiced[f] {
            continue;
        }
        match last {
            Some(l) if f - l <= PHRASE_GAP => {
                for slot in phrase.iter_mut().take(f).skip(l) {
                    *slot = true;
                }
            }
            _ => starts.push(f),
        }
        phrase[f] = true;
        last = Some(f);
    }
    // Near speech: from 10 frames before a phrase (the processors' delay and look-ahead) to `AFTER_PHRASE` after.
    let mut near = phrase.clone();
    for f in 0..frames {
        if phrase[f] {
            for slot in near
                .iter_mut()
                .skip(f.saturating_sub(10))
                .take(AFTER_PHRASE + 10)
            {
                *slot = true;
            }
        }
    }
    // Voice that matters: loud, and clear of the noise (what the microphone heard besides the speech).
    let strong: Vec<bool> = (0..frames)
        .map(|f| {
            let span = f * FRAME..(f + 1) * FRAME;
            let noise: Vec<f32> = mic[span.clone()]
                .iter()
                .zip(&clean[span])
                .map(|(m, c)| m - c)
                .collect();
            clean_db[f] > loudest - 20.0 && clean_db[f] > db(power(&noise)) + 6.0
        })
        .collect();
    // The gate's verdict for the output frame holding the middle of clean frame `f`.
    let open_at = |f: usize| {
        open.get((f * FRAME + FRAME / 2 + lag) / FRAME)
            .copied()
            .unwrap_or(false)
    };
    let out_db = |f: usize| db(power(&output[f * FRAME + lag..(f + 1) * FRAME + lag]));
    let in_db = |f: usize| db(power(&mic[f * FRAME..(f + 1) * FRAME]));
    let counted = |f: usize| f >= WARMUP_FRAMES;
    let mut gains: Vec<f64> = (0..frames)
        .filter(|f| counted(*f) && voiced[*f])
        .map(|f| out_db(f) - in_db(f))
        .collect();
    gains.sort_by(f64::total_cmp);
    let gain_db = gains.get(gains.len() / 2).copied().unwrap_or(f64::NAN);
    // Onsets: frames from each phrase's start until the gate first opens in it.
    let mut onsets = Vec::new();
    for &start in starts.iter().filter(|s| counted(**s)) {
        let mut f = start;
        while f < frames && phrase[f] && !open_at(f) {
            f += 1;
        }
        onsets.push((f - start) as f64 * 20.0);
    }
    // Drops: inside a phrase, after the gate opened in it, a run of closed frames.
    let (mut phrase_frames, mut phrase_open, mut gate_drops) = (0usize, 0usize, 0usize);
    let mut strong_drops = 0usize;
    let (mut opened_in_phrase, mut closed_run, mut run_strong) = (false, false, false);
    for f in 0..frames {
        if !phrase[f] {
            strong_drops += usize::from(closed_run && run_strong && opened_in_phrase);
            opened_in_phrase = false;
            closed_run = false;
            run_strong = false;
            continue;
        }
        let is_open = open_at(f);
        if counted(f) {
            phrase_frames += 1;
            phrase_open += usize::from(is_open);
            if !is_open && opened_in_phrase && !closed_run {
                gate_drops += 1;
            }
        }
        if is_open && closed_run && run_strong {
            strong_drops += 1;
        }
        if !is_open && counted(f) && opened_in_phrase {
            run_strong = (closed_run && run_strong) || strong[f];
        } else {
            run_strong = false;
        }
        closed_run = !is_open && counted(f) && opened_in_phrase;
        opened_in_phrase |= is_open;
    }
    let (mut voiced_sent, mut dipped, mut dips, mut in_dip) = (0usize, 0usize, 0usize, false);
    let mut surges = 0usize;
    let (mut sent_power, mut input_power, mut input_frames) = (0.0f64, 0.0f64, 0usize);
    let (mut quiet_frames, mut quiet_open) = (0usize, 0usize);
    let (mut quiet_in, mut quiet_out) = (0.0f64, 0.0f64);
    for f in (0..frames).filter(|f| counted(*f)) {
        if !near[f] {
            quiet_frames += 1;
            quiet_open += usize::from(open_at(f));
            quiet_in += power(&mic[f * FRAME..(f + 1) * FRAME]);
            quiet_out += power(&output[f * FRAME + lag..(f + 1) * FRAME + lag]);
        }
        if voiced[f] {
            input_power += power(&mic[f * FRAME..(f + 1) * FRAME]);
            input_frames += 1;
        }
        if !(voiced[f] && open_at(f)) {
            in_dip = false;
            continue;
        }
        voiced_sent += 1;
        sent_power += power(&output[f * FRAME + lag..(f + 1) * FRAME + lag]);
        // Only frames well above the noise: a quiet tail may rightly be taken down to the noise floor.
        surges += usize::from(out_db(f) - in_db(f) > gain_db + DIP_DB);
        if clean_db[f] > loudest - 20.0 && out_db(f) - in_db(f) < gain_db - DIP_DB {
            dipped += 1;
            dips += usize::from(!in_dip);
            in_dip = true;
        } else {
            in_dip = false;
        }
    }
    // Five-second windows from the call's start: the level of the voiced frames the gate let out in each.
    let window_db = |w: usize| -> Option<f64> {
        let span = w * 250..((w + 1) * 250).min(frames);
        let sent: Vec<usize> = span.filter(|f| voiced[*f] && open_at(*f)).collect();
        (sent.len() >= 25).then(|| {
            db(sent
                .iter()
                .map(|f| power(&output[f * FRAME + lag..(f + 1) * FRAME + lag]))
                .sum::<f64>()
                / sent.len() as f64)
        })
    };
    let first_db = window_db(0).unwrap_or(-100.0);
    let later: Vec<f64> = (1..frames / 250).filter_map(window_db).collect();
    let window_low_db = later.iter().copied().fold(f64::INFINITY, f64::min);
    let window_high_db = later.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Outcome {
        first_db,
        window_low_db,
        window_high_db,
        input_db: db(input_power / input_frames.max(1) as f64),
        sent_db: db(sent_power / voiced_sent.max(1) as f64),
        gain_db,
        open_share: phrase_open as f64 / phrase_frames.max(1) as f64,
        gate_drops,
        strong_drops,
        onset_ms: onsets.iter().sum::<f64>() / onsets.len().max(1) as f64,
        dip_share: dipped as f64 / voiced_sent.max(1) as f64,
        dips,
        surges,
        noise_open: quiet_open as f64 / quiet_frames.max(1) as f64,
        noise_left_db: db(quiet_out) - db(quiet_in),
    }
}

pub(crate) fn show(label: &str, o: &Outcome) {
    println!(
        "{label:<46} in {:+6.1} sent {:+6.1} gain {:+5.1} | open {:5.1}% drops {:3}/{:2} onset {:4.0}ms | \
         dips {:3} ({:4.1}%) surges {:3} | noise open {:5.1}% left {:+6.1} | first {:+6.1} per 5 s {:+6.1}..{:+6.1} ({:4.1})",
        o.input_db,
        o.sent_db,
        o.gain_db,
        o.open_share * 100.0,
        o.gate_drops,
        o.strong_drops,
        o.onset_ms,
        o.dips,
        o.dip_share * 100.0,
        o.surges,
        o.noise_open * 100.0,
        o.noise_left_db,
        o.first_db,
        o.window_low_db,
        o.window_high_db,
        o.spread_db()
    );
}

/// With the default chain (DPDFNet, gain control, echo cancellation) and automatic sensitivity, sentences in a
/// quiet room go out whole: the gate opens on the first syllable and stays open through them. Holding the speech
/// detector to 0.8 (Krisp's activation while gain control is on) cut 160 ms from every sentence's start and closed
/// the gate on 15 % of the speech.
#[test]
fn the_gate_keeps_sentences_whole_with_the_default_chain() {
    let scene = scene(-26.0, true, None, false, Far::Nobody, 15.0);
    let outcome = run(&scene, Chain::DEFAULTS, Far::Nobody, Tuning::default());
    show("defaults, speech -26 dBFS trailing off", &outcome);
    assert!(outcome.open_share > 0.9, "{outcome:?}");
    assert!(outcome.onset_ms < 80.0, "{outcome:?}");
    assert!(outcome.noise_open < 0.05, "{outcome:?}");
}

/// How far before its end the gate closed on each phrase of `clean` longer than 300 ms, in 10 ms blocks (0 when it
/// stayed open to the end). A phrase is a run of 10 ms blocks within 35 dB of the loudest, gaps under 150 ms merged;
/// `open` is one verdict per 20 ms frame, `lag` the processing delay in samples.
pub(crate) fn phrase_ends_cut(clean: &[f32], open: &[bool], lag: usize) -> Vec<usize> {
    let levels: Vec<f64> = clean
        .chunks(480)
        .map(|b| 10.0 * power(b).max(1e-20).log10())
        .collect();
    let peak = levels.iter().copied().fold(f64::MIN, f64::max);
    let mut phrases: Vec<(usize, usize)> = Vec::new();
    for (n, level) in levels.iter().enumerate() {
        if peak - level < 35.0 {
            match phrases.last_mut() {
                Some((_, end)) if n - *end <= 15 => *end = n + 1,
                _ => phrases.push((n, n + 1)),
            }
        }
    }
    let open_at = |block: usize| {
        open.get((block * 480 + lag) / FRAME)
            .copied()
            .unwrap_or(false)
    };
    phrases
        .into_iter()
        .filter(|(start, end)| end - start >= 30)
        .map(
            |(start, end)| match (start..end).rev().find(|n| open_at(*n)) {
                Some(last) => end - 1 - last,
                None => end - start,
            },
        )
        .collect()
}

/// A quiet microphone (speech between -42 and -60 dBFS, every sentence trailing off by 15 dB) through the default
/// chain and automatic sensitivity: the gate stays open to the end of every phrase. It used to close on the quiet end
/// of more than a quarter of them, cutting their last syllables for listeners and darkening the speaking ring before
/// the phrase was over: the speech detector forgot the voice every 1.5 s, and the RNN alone let go of quiet
/// syllables that WebRTC's detector, the official engine's, kept.
#[test]
fn a_quiet_microphone_keeps_the_ends_of_its_phrases() {
    let scene = quiet_call_scene(40.0);
    let prefs = Chain::DEFAULTS.prefs();
    let mut processor = ready_processor(&prefs);
    processor.reset();
    let mut gate = Gate::new();
    let mut output = Vec::with_capacity(scene.mic.len());
    let mut open = Vec::new();
    for chunk in scene.mic.as_chunks::<FRAME>().0 {
        let mut frame: Frame = *chunk;
        open.push(crate::audio::process_frame(
            &mut frame,
            &mut processor,
            &mut gate,
            &prefs,
        ));
        output.extend_from_slice(&frame);
    }
    let delay = lag(&scene.clean, &output);
    let cut = phrase_ends_cut(&scene.clean, &open, delay);
    let lost: Vec<usize> = cut.iter().copied().filter(|blocks| *blocks > 5).collect();
    println!(
        "phrases {} delay {delay} cut by more than 50 ms {lost:?}",
        cut.len()
    );
    assert!(cut.len() >= 20, "{cut:?}");
    assert!(
        lost.is_empty(),
        "phrase ends cut, in 10 ms blocks: {lost:?} of {}",
        cut.len()
    );
}

/// Typing over a -60 dBFS room, nobody talking, and where each key goes down: a 2 ms contact burst peaking near
/// -20 dBFS, then the case ringing for some 30 ms.
fn typing(seconds: f32) -> (Vec<f32>, Vec<usize>) {
    let mut mic = background((seconds * 48_000.0) as usize, -60.0, 17);
    let mut rng = Lcg(41);
    let mut keys = Vec::new();
    let mut at = 3_000;
    while at + 2 * 1_920 < mic.len() {
        keys.push(at);
        let ring = [420.0f32, 1_150.0, 2_600.0, 4_300.0]
            .map(|hz| (hz * (1.0 + 0.2 * rng.next()), rng.next() * 6.0));
        for n in 0..1_920 {
            let t = n as f32 / 48_000.0;
            let burst = rng.next() * 2.0 * (-t / 0.001).exp();
            let case: f32 = ring
                .iter()
                .map(|(hz, phase)| (std::f32::consts::TAU * hz * t + phase).sin())
                .sum();
            mic[at + n] += 0.1 * (burst + case * 0.12 * (-t / 0.008).exp());
        }
        at += 7_000 + ((rng.next() + 0.5) * 9_000.0) as usize;
    }
    (mic, keys)
}

/// DPDFNet works on typing before the first words of a call or a Mic Test. The model used to wait for the
/// talker's level, so until someone had talked the choice was standard suppression, which leaves key clicks alone, and
/// the gate, opened by WebRTC's detector behind DPDFNet, sent them 99 % of the time.
#[test]
fn deepfilternet_takes_typing_out_before_anyone_has_talked() {
    let (mic, keys) = typing(8.0);
    // The level of the median key against the microphone (dB), and the share of frames the gate let out.
    let run = |suppression: Suppression, delay: usize| -> (f64, f64) {
        let prefs = Chain {
            suppression,
            ..Chain::DEFAULTS
        }
        .prefs();
        let mut processor = ready_processor(&prefs);
        processor.reset();
        let mut gate = Gate::new();
        let (mut output, mut open) = (Vec::new(), Vec::new());
        for chunk in mic.as_chunks::<FRAME>().0 {
            let mut frame: Frame = *chunk;
            open.push(crate::audio::process_frame(
                &mut frame,
                &mut processor,
                &mut gate,
                &prefs,
            ));
            output.extend_from_slice(&frame);
        }
        let mut left: Vec<f64> = keys
            .iter()
            .filter(|at| **at >= 48_000 && **at + delay + 1_920 <= output.len())
            .map(|at| {
                db(power(&output[at + delay..at + delay + 1_920]))
                    - db(power(&mic[*at..at + 1_920]))
            })
            .collect();
        left.sort_by(f64::total_cmp);
        let sent = open.iter().filter(|open| **open).count();
        (left[left.len() / 2], sent as f64 / open.len() as f64)
    };
    let none = run(Suppression::None, 0);
    let standard = run(Suppression::Standard, 0);
    let deep = run(Suppression::Dpdfnet, 1_440);
    println!("keys left (dB), gate open: none {none:?} standard {standard:?} deep {deep:?}");
    assert!(deep.0 < standard.0 - 10.0, "{deep:?} against {standard:?}");
    assert!(deep.1 < 0.5, "{deep:?}");
}

/// With a manual threshold, keys over it neither light the ring nor go out while the network takes them out of the
/// microphone, and speech over it goes out as it does without the network.
#[test]
fn a_manual_threshold_opens_on_speech_and_not_on_keys_the_network_takes_out() {
    let run = |mic: &[f32], suppression: Suppression| -> Vec<bool> {
        let prefs = Chain {
            suppression,
            ..Chain::DEFAULTS
        }
        .prefs();
        prefs.set_auto_threshold(false);
        prefs.set_threshold_db(-65.0);
        let mut processor = ready_processor(&prefs);
        processor.reset();
        let mut gate = Gate::new();
        mic.as_chunks::<FRAME>()
            .0
            .iter()
            .map(|chunk| {
                let mut frame: Frame = *chunk;
                crate::audio::process_frame(&mut frame, &mut processor, &mut gate, &prefs)
            })
            .collect()
    };
    let share = |open: &[bool]| open.iter().filter(|open| **open).count() as f64 / open.len() as f64;
    let (keys, _) = typing(8.0);
    let (loud, taken) = (
        share(&run(&keys, Suppression::None)),
        share(&run(&keys, Suppression::Dpdfnet)),
    );
    println!("keys: open {loud:.3}, with the network {taken:.3}");
    assert!(loud > 0.5 && taken < 0.02, "{loud} {taken}");
    for level in [-40.0, -26.0, -12.0] {
        let scene = scene(level, true, Some(-60.0), false, Far::Nobody, 20.0);
        let raw = run(&scene.mic, Suppression::None);
        let sent = run(&scene.mic, Suppression::Dpdfnet);
        let loudest = scene
            .clean
            .as_chunks::<FRAME>()
            .0
            .iter()
            .map(|frame| db(power(frame)))
            .fold(f64::MIN, f64::max);
        // The network's sound is a frame and a half late: a frame of speech goes out with the second one after it.
        let voiced: Vec<usize> = (WARMUP_FRAMES..raw.len() - 2)
            .filter(|f| {
                raw[*f] && db(power(&scene.clean[f * FRAME..(f + 1) * FRAME])) > loudest - VOICED_DB
            })
            .collect();
        let lost = voiced.iter().filter(|f| !sent[**f + 2]).count();
        println!("speech {level} dBFS: {lost} of {} voiced frames lost", voiced.len());
        assert!(voiced.len() > 100, "{}", voiced.len());
        assert!(lost * 50 <= voiced.len(), "{lost} of {}", voiced.len());
    }
}

/// The full matrix: every suppression choice, gain control and echo cancellation on and off, three microphone
/// levels, quiet and noisy rooms.
#[test]
#[ignore = "measurement report; prints numbers"]
fn report() {
    let seconds = 30.0;
    let tuning = Tuning::default();
    for (noise, with_clicks) in [(None, false), (Some(-50.0), false), (Some(-40.0), true)] {
        for level in [-40.0, -26.0, -12.0] {
            for tails in [false, true] {
                let far = Far::Nobody;
                let scene = scene(level, tails, noise, with_clicks, far, seconds);
                println!(
                    "=== speech {level} dBFS{}, background {noise:?} dBFS{}",
                    if tails { " trailing off" } else { "" },
                    if with_clicks { " + clicks" } else { "" }
                );
                for suppression in [
                    Suppression::None,
                    Suppression::Standard,
                    Suppression::Dpdfnet,
                ] {
                    for agc in [false, true] {
                        for echo in [false, true] {
                            let chain = Chain {
                                suppression,
                                agc,
                                echo,
                            };
                            let outcome = run(&scene, chain, far, tuning);
                            show(&format!("{suppression:?} agc={agc} echo={echo}"), &outcome);
                        }
                    }
                }
            }
        }
    }
    println!("=== far end talking, defaults, speech -26 dBFS, background -50 dBFS");
    for far in [Far::Headphones, Far::Speakers] {
        let scene = scene(-26.0, true, Some(-50.0), false, far, seconds);
        show(
            &format!("{far:?}"),
            &run(&scene, Chain::DEFAULTS, far, tuning),
        );
    }
}

/// The gate's activation and hold against drops inside phrases and openings on noise, over the defaults' chain.
#[test]
#[ignore = "measurement report; prints numbers"]
fn sweep_gate() {
    let seconds = 30.0;
    let mut tunings = Vec::new();
    for (activation, holding) in [(0.6, 0.3), (0.5, 0.3), (0.5, 0.2), (0.5, 0.1), (0.3, 0.1)] {
        for trailing in [10u32, 25] {
            tunings.push(Tuning {
                activation,
                holding,
                trailing,
            });
        }
    }
    for (noise, with_clicks) in [(None, false), (Some(-50.0), false), (Some(-40.0), true)] {
        for level in [-40.0, -26.0, -12.0] {
            let scene = scene(level, true, noise, with_clicks, Far::Nobody, seconds);
            println!(
                "=== speech {level} dBFS trailing off, background {noise:?}, clicks {with_clicks}"
            );
            for tuning in &tunings {
                let outcome = run(&scene, Chain::DEFAULTS, Far::Nobody, *tuning);
                show(
                    &format!(
                        "act {} hold {} trail {}",
                        tuning.activation, tuning.holding, tuning.trailing
                    ),
                    &outcome,
                );
            }
        }
    }
}

/// The microphone's level against what goes out, with DPDFNet and without it, gain control and echo
/// cancellation on.
#[test]
#[ignore = "measurement report; prints numbers"]
fn sweep_microphone_level() {
    let seconds = 30.0;
    for noise in [None, Some(-60.0), Some(-50.0)] {
        for level in [-50.0, -40.0, -33.0, -26.0, -12.0] {
            let scene = scene(level, true, noise, false, Far::Nobody, seconds);
            println!("=== speech {level} dBFS trailing off, background {noise:?}");
            for suppression in [
                Suppression::None,
                Suppression::Standard,
                Suppression::Dpdfnet,
            ] {
                let chain = Chain {
                    suppression,
                    ..Chain::DEFAULTS
                };
                show(
                    &format!("{suppression:?}"),
                    &run(&scene, chain, Far::Nobody, Tuning::default()),
                );
            }
        }
    }
}

/// Standard suppression and the default chain (DPDFNet) over one scene.
fn against_standard(scene: &Scene) -> (Outcome, Outcome) {
    let standard = Chain {
        suppression: Suppression::Standard,
        ..Chain::DEFAULTS
    };
    (
        run(scene, standard, Far::Nobody, Tuning::default()),
        run(scene, Chain::DEFAULTS, Far::Nobody, Tuning::default()),
    )
}

/// The voice reaches listeners equally loud and whole from every microphone the talker is 10 dB over the room of,
/// however quiet, and nothing goes out between sentences.
#[test]
fn a_quiet_microphone_goes_out_as_loud_as_any_other() {
    let mut scenes = vec![("quiet call profile".to_string(), quiet_call_scene(60.0))];
    for (level, noise) in [
        (-50.0, None),
        (-40.0, None),
        (-26.0, None),
        (-12.0, None),
        (-50.0, Some(-65.0)),
        (-40.0, Some(-60.0)),
        (-26.0, Some(-45.0)),
    ] {
        scenes.push((
            format!("{level}, {noise:?}"),
            scene(level, true, noise, false, Far::Nobody, 30.0),
        ));
    }
    for (name, scene) in &scenes {
        let sent = run(scene, Chain::DEFAULTS, Far::Nobody, Tuning::default());
        show(name, &sent);
        assert!((-26.0..=-17.0).contains(&sent.sent_db), "{name}: {sent:?}");
        assert!(sent.open_share > 0.95, "{name}: {sent:?}");
        assert!(sent.strong_drops == 0, "{name}: {sent:?}");
        assert!(sent.onset_ms < 40.0, "{name}: {sent:?}");
        assert!(sent.dip_share < 0.02, "{name}: {sent:?}");
        // The recording has a breath between two of its sentences.
        assert!(sent.noise_open < 0.1, "{name}: {sent:?}");
        assert!(sent.noise_left_db < -5.0, "{name}: {sent:?}");
    }
}

/// At ordinary and loud microphone levels the model carries the voice, at about the level standard suppression sends.
#[test]
fn an_ordinary_microphone_stays_with_the_model() {
    let scenes = [
        (
            "-26, none",
            scene(-26.0, true, None, false, Far::Nobody, 30.0),
            false,
        ),
        (
            "-26, -50",
            scene(-26.0, true, Some(-50.0), false, Far::Nobody, 30.0),
            true,
        ),
        (
            "-12, none",
            scene(-12.0, true, None, false, Far::Nobody, 30.0),
            false,
        ),
        (
            "-12, -50",
            scene(-12.0, true, Some(-50.0), false, Far::Nobody, 30.0),
            true,
        ),
    ];
    for (name, scene, has_noise) in &scenes {
        let (standard, deep) = against_standard(scene);
        show(&format!("{name}, standard"), &standard);
        show(&format!("{name}, DPDFNet"), &deep);
        let against = format!("{name}: {deep:?} against {standard:?}");
        assert!((deep.sent_db - standard.sent_db).abs() <= 3.5, "{against}");
        assert!(deep.surges <= standard.surges + 5, "{against}");
        // Over room noise the model removes more noise than standard suppression; over -95 dBFS dither alone
        // (-12, none), running both stages on every hop leaves about -109 dBFS (-13.8 dB vs Standard's -15.1 dB).
        let margin = if *has_noise { 0.0 } else { 2.0 };
        assert!(
            deep.noise_left_db <= standard.noise_left_db + margin,
            "{against}"
        );
    }
}

/// Per-frame traces for offline study, written as CSV to the folder in `CAPTURE_LAB_TRACE`: the clean speech's,
/// microphone's and output's levels (dBFS), the gate's verdict and the speech probability it saw.
#[test]
#[ignore = "writes traces for study"]
fn trace() {
    let Ok(folder) = std::env::var("CAPTURE_LAB_TRACE") else {
        return;
    };
    let raw = Chain {
        suppression: Suppression::None,
        agc: false,
        echo: false,
    };
    for (name, level, tails, noise, chain) in [
        ("raw_m26", -26.0, false, None, raw),
        ("raw_m26_tails_n50", -26.0, true, Some(-50.0), raw),
        ("def_m26", -26.0, false, None, Chain::DEFAULTS),
        (
            "def_m26_tails_n50",
            -26.0,
            true,
            Some(-50.0),
            Chain::DEFAULTS,
        ),
        ("def_m12_n50", -12.0, false, Some(-50.0), Chain::DEFAULTS),
    ] {
        let scene = scene(level, tails, noise, false, Far::Nobody, 30.0);
        let prefs = chain.prefs();
        let mut processor = ready_processor(&prefs);
        processor.reset();
        let mut gate = Gate::new();
        let mut csv = String::from(
            "frame,clean_db,mic_db,out_db,open,probability
",
        );
        for f in 0..scene.mic.len() / FRAME {
            let span = f * FRAME..(f + 1) * FRAME;
            let mut frame: Frame = scene.mic[span.clone()].try_into().unwrap();
            let open = crate::audio::process_frame(&mut frame, &mut processor, &mut gate, &prefs);
            csv.push_str(&format!(
                "{f},{:.2},{:.2},{:.2},{},{:.3}
",
                db(power(&scene.clean[span.clone()])),
                db(power(&scene.mic[span])),
                db(power(&frame)),
                u8::from(open),
                gate.last_probability
            ));
        }
        std::fs::write(format!("{folder}/{name}.csv"), csv).unwrap();
    }
}
