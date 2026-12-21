//! Long-call, multi-voice and ablation measurements of DeepFilterNet 3's voiced gain stability,
//! local SNR stage switching, drift over time and runtime cost.
//!
//! Run ignored reports with:
//! `cargo test --release --locked --offline -p dc-voice deep_lab:: -- --include-ignored --nocapture --test-threads=1`
use crate::Frame;
use crate::capture_lab::{Chain, Far, Scene, background, scene};
use crate::level_lab::{active_db, scaled};
use crate::process::{
    DEEP_EVAL_LOCK, DEEP_STAGE_HOPS, DEEP_TUNING, DEEP_WAIT_OFFLINE, DeepStage, DeepTuning,
    MODEL_SPEECH_OVERRIDE, QUIET_FALLBACK_OFF, Suppression,
};
use crate::speech_lab::{FRAME, ready_processor};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

const BLOCK: usize = 480;
const RATE: usize = 48_000;
/// Five seconds of warm-up skipped from steady-state summary metrics.
const WARMUP_FRAMES: usize = 250;

fn power(samples: &[f32]) -> f64 {
    samples
        .iter()
        .map(|s| f64::from(*s) * f64::from(*s))
        .sum::<f64>()
        / samples.len().max(1) as f64
}

fn db(p: f64) -> f64 {
    10.0 * p.max(1e-20).log10()
}

fn percentile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let idx = ((sorted.len() - 1) as f64 * q).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

/// Reads a 16-bit PCM WAV file (mono or first channel of multi-channel) as normalized f32 samples.
pub(crate) fn read_wav_mono(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(format!("{}: not a RIFF/WAVE file", path.display()));
    }
    let mut pos = 12usize;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut audio_format = 0u16;
    let mut data_slice: Option<&[u8]> = None;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body_start = pos + 8;
        let body_end = (body_start + size).min(bytes.len());
        if id == b"fmt " && body_end - body_start >= 16 {
            audio_format = u16::from_le_bytes(bytes[body_start..body_start + 2].try_into().unwrap());
            channels = u16::from_le_bytes(bytes[body_start + 2..body_start + 4].try_into().unwrap());
            sample_rate =
                u32::from_le_bytes(bytes[body_start + 4..body_start + 8].try_into().unwrap());
            bits_per_sample =
                u16::from_le_bytes(bytes[body_start + 14..body_start + 16].try_into().unwrap());
        } else if id == b"data" {
            data_slice = Some(&bytes[body_start..body_end]);
        }
        pos = body_start + size + (size & 1);
    }
    let data = data_slice.ok_or_else(|| format!("{}: missing data chunk", path.display()))?;
    if channels == 0 || sample_rate == 0 {
        return Err(format!("{}: missing fmt chunk", path.display()));
    }
    let ch = usize::from(channels);
    let mut out = Vec::new();
    match (audio_format, bits_per_sample) {
        (1, 16) => {
            let step = ch * 2;
            out.reserve(data.len() / step);
            for frame in data.chunks_exact(step) {
                let sample = i16::from_le_bytes([frame[0], frame[1]]);
                out.push(f32::from(sample) / 32768.0);
            }
        }
        (3, 32) => {
            let step = ch * 4;
            out.reserve(data.len() / step);
            for frame in data.chunks_exact(step) {
                out.push(f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]));
            }
        }
        _ => {
            return Err(format!(
                "{}: unsupported format={audio_format} bits={bits_per_sample}",
                path.display()
            ));
        }
    }
    Ok((out, sample_rate))
}

/// Writes mono 48 kHz 16-bit PCM WAV.
pub(crate) fn write_wav_mono(path: &Path, samples: &[f32], sample_rate: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    buf.extend_from_slice(&2u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let clamped = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let v = (clamped * 32767.0).round() as i16;
        buf.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, buf).map_err(|e| format!("{}: {e}", path.display()))
}

/// Builds a synthetic scene from arbitrary clean speech (48 kHz mono), repeating to `seconds`
/// with 3.4 s talk / 1.6 s pause cadence, optional 15 dB sentence tail roll-off, and room noise.
fn build_scene_from_clean(
    base_clean: &[f32],
    level_db: f64,
    tails: bool,
    noise_db: Option<f64>,
    seconds: f32,
) -> Scene {
    let total = (seconds * RATE as f32) as usize;
    let voice = scaled(base_clean, level_db);
    let (talk, pause) = (163_200usize, 76_800usize);
    let mut clean = Vec::with_capacity(total);
    let mut from = 0usize;
    while clean.len() < total {
        let take = talk.min(voice.len() - from);
        let start = clean.len();
        clean.extend_from_slice(&voice[from..from + take]);
        if tails {
            for (n, sample) in clean[start..].iter_mut().enumerate() {
                *sample *= 10f32.powf(-15.0 / 20.0 * n as f32 / take.max(1) as f32);
            }
        }
        from = (from + take) % voice.len();
        clean.resize(clean.len() + pause, 0.0);
    }
    clean.truncate(total);
    let len = clean.len();
    let mut seed = 3u32;
    let mut mic: Vec<f32> = clean
        .iter()
        .map(|s| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let dither = ((seed >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.000_06;
            s + dither
        })
        .collect();
    if let Some(noise) = noise_db {
        for (sample, n) in mic.iter_mut().zip(background(len, noise, 17)) {
            *sample += n;
        }
    }
    Scene {
        clean,
        mic,
        far: vec![0.0; len],
    }
}

/// Loads matched VoiceBank-DEMAND clean/noisy pairs for one speaker prefix (e.g. "p232" or "p257")
/// from `<dir>/clean_testset_wav` and `<dir>/noisy_testset_wav`, concatenating with 0.5 s pauses
/// (with matched noise floor from the utterance tail) up to `target_seconds`.
fn load_voicebank_speaker(
    dir: &Path,
    speaker: &str,
    target_seconds: f32,
    scale_clean_to_db: Option<f64>,
) -> Result<Scene, String> {
    let clean_dir = dir.join("clean_testset_wav");
    let noisy_dir = dir.join("noisy_testset_wav");
    let mut names: Vec<String> = std::fs::read_dir(&clean_dir)
        .map_err(|e| format!("{}: {e}", clean_dir.display()))?
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().to_string_lossy().into_owned();
            (name.starts_with(speaker) && name.ends_with(".wav")).then_some(name)
        })
        .collect();
    names.sort();
    if names.is_empty() {
        return Err(format!("no {speaker}*.wav in {}", clean_dir.display()));
    }
    let mut utts: Vec<(Vec<f32>, Vec<f32>)> = Vec::with_capacity(names.len());
    for name in &names {
        let (c, sr_c) = read_wav_mono(&clean_dir.join(name))?;
        let (n, sr_n) = read_wav_mono(&noisy_dir.join(name))?;
        if sr_c != RATE as u32 || sr_n != RATE as u32 {
            return Err(format!("{name}: expected 48 kHz, got {sr_c}/{sr_n}"));
        }
        let len = c.len().min(n.len());
        utts.push((c[..len].to_vec(), n[..len].to_vec()));
    }
    let total = (target_seconds * RATE as f32) as usize;
    let pause = RATE / 2; // 0.5 s pause between utterances
    let mut clean = Vec::with_capacity(total + RATE * 5);
    let mut mic = Vec::with_capacity(total + RATE * 5);
    let mut idx = 0usize;
    while clean.len() < total {
        let (c, n) = &utts[idx % utts.len()];
        clean.extend_from_slice(c);
        mic.extend_from_slice(n);
        // Pause: silence in clean, and the utterance's own noise-only tail (n - c) in mic.
        let mut p = 0usize;
        while p < pause {
            let src = p % c.len().max(1);
            clean.push(0.0);
            mic.push(n[src] - c[src]);
            p += 1;
        }
        idx += 1;
    }
    clean.truncate(total);
    mic.truncate(total);
    if let Some(target_db) = scale_clean_to_db {
        let cur = active_db(&clean);
        let gain = 10f64.powf((target_db - cur) / 20.0) as f32;
        for s in &mut clean {
            *s *= gain;
        }
        for s in &mut mic {
            *s *= gain;
        }
    }
    let len = clean.len();
    Ok(Scene {
        clean,
        mic,
        far: vec![0.0; len],
    })
}

/// Coarse 10 ms envelope lag, then sample-accurate cross-correlation within ±480 samples.
fn exact_lag(clean: &[f32], output: &[f32]) -> usize {
    let env = |s: &[f32]| -> Vec<f64> { s.chunks(BLOCK).map(|b| power(b).sqrt()).collect() };
    let max_samples = clean.len().min(output.len()).min(RATE * 30);
    let (a, b) = (env(&clean[..max_samples]), env(&output[..max_samples]));
    let coarse = (0..12)
        .max_by(|&x, &y| {
            let score = |lag: usize| -> f64 {
                let n = a.len().min(b.len().saturating_sub(lag));
                let dot: f64 = (0..n).map(|i| a[i] * b[i + lag]).sum();
                let norm: f64 = (0..n).map(|i| b[i + lag] * b[i + lag]).sum();
                dot / norm.sqrt().max(1e-12)
            };
            score(x).total_cmp(&score(y))
        })
        .unwrap_or(0)
        * BLOCK;
    let start_lag = coarse.saturating_sub(BLOCK);
    let end_lag = (coarse + BLOCK).min(output.len().saturating_sub(RATE));
    // Search on a 10 s post-warmup slice for speed and accuracy.
    let slice_start = (WARMUP_FRAMES * FRAME).min(clean.len() / 4);
    let slice_len = (RATE * 10)
        .min(clean.len().saturating_sub(slice_start))
        .min(output.len().saturating_sub(slice_start + end_lag));
    if slice_len < RATE {
        return coarse;
    }
    let mut best = (coarse, f64::NEG_INFINITY);
    // Two-stage fine search: step 8, then step 1 around winner.
    for lag in (start_lag..=end_lag).step_by(8) {
        let mut dot = 0.0f64;
        let mut norm = 0.0f64;
        for i in (0..slice_len).step_by(2) {
            let c = f64::from(clean[slice_start + i]);
            let o = f64::from(output[slice_start + i + lag]);
            dot += c * o;
            norm += o * o;
        }
        let score = dot / norm.sqrt().max(1e-12);
        if score > best.1 {
            best = (lag, score);
        }
    }
    let fine_start = best.0.saturating_sub(16);
    let fine_end = (best.0 + 16).min(end_lag);
    for lag in fine_start..=fine_end {
        let mut dot = 0.0f64;
        let mut norm = 0.0f64;
        for i in 0..slice_len {
            let c = f64::from(clean[slice_start + i]);
            let o = f64::from(output[slice_start + i + lag]);
            dot += c * o;
            norm += o * o;
        }
        let score = dot / norm.sqrt().max(1e-12);
        if score > best.1 {
            best = (lag, score);
        }
    }
    best.0
}

fn si_sdr(clean: &[f32], output: &[f32]) -> f64 {
    let n = clean.len().min(output.len());
    if n == 0 {
        return f64::NAN;
    }
    let mean_c = clean[..n].iter().map(|&s| f64::from(s)).sum::<f64>() / n as f64;
    let mean_o = output[..n].iter().map(|&s| f64::from(s)).sum::<f64>() / n as f64;
    let (mut dot, mut cc, mut oo) = (0.0f64, 0.0f64, 0.0f64);
    for i in 0..n {
        let c = f64::from(clean[i]) - mean_c;
        let o = f64::from(output[i]) - mean_o;
        dot += c * o;
        cc += c * c;
        oo += o * o;
    }
    if cc < 1e-18 || oo < 1e-18 {
        return f64::NAN;
    }
    let alpha = dot / cc;
    let target_e = alpha * alpha * cc;
    let noise_e = (oo - target_e).max(1e-20);
    10.0 * (target_e.max(1e-20) / noise_e).log10()
}

#[derive(Clone, Copy, Debug)]
struct SignalMetrics {
    gain_med: f64,
    gain_p10: f64,
    gain_p90: f64,
    cut6_pct: f64,
    cut10_pct: f64,
    jumps6_per_min: f64,
    spread5s_db: f64,
    si_sdr_db: f64,
    noise_left_db: f64,
}

#[derive(Clone, Copy, Debug, Default)]
struct StageMetrics {
    lsnr_med: f64,
    lsnr_p10: f64,
    muted_pct: f64,
    both_pct: f64,
    erb_pct: f64,
    bypass_pct: f64,
    switches_per_min: f64,
    clip_pct: f64,
    model_share_pct: f64,
}

#[derive(Clone, Copy, Debug)]
struct MinuteRow {
    minute: usize,
    lsnr_med: f64,
    lsnr_p10: f64,
    muted_pct: f64,
    both_pct: f64,
    erb_pct: f64,
    bypass_pct: f64,
    switches: usize,
    den_gain_med: f64,
    den_p10: f64,
    den_cut6_pct: f64,
    den_cut10_pct: f64,
    den_jumps6: usize,
    chain_cut6_pct: f64,
    chain_cut10_pct: f64,
    chain_jumps6: usize,
    si_sdr_db: f64,
}

struct EvalResult {
    denoised: SignalMetrics,
    chain: SignalMetrics,
    stages: StageMetrics,
    minutes: Vec<MinuteRow>,
}

fn measure_signal(
    clean: &[f32],
    mic: &[f32],
    output: &[f32],
    start_frame: usize,
    end_frame: usize,
    lag: usize,
    voiced_thresh_db: f64,
) -> SignalMetrics {
    let frames = end_frame
        .min(clean.len() / FRAME)
        .min(output.len().saturating_sub(lag) / FRAME);
    let start = start_frame.min(frames);
    let clean_db: Vec<f64> = (0..frames)
        .map(|f| db(power(&clean[f * FRAME..(f + 1) * FRAME])))
        .collect();
    let voiced: Vec<bool> = clean_db.iter().map(|&d| d > voiced_thresh_db).collect();
    // Pause: at least 10 frames (200 ms) away from any voiced frame.
    let mut near_voice = vec![false; frames];
    for (f, &is_voiced) in voiced.iter().enumerate().take(frames) {
        if is_voiced {
            let lo = f.saturating_sub(10);
            let hi = (f + 11).min(frames);
            for slot in &mut near_voice[lo..hi] {
                *slot = true;
            }
        }
    }
    let mut frame_gains: Vec<(usize, f64)> = Vec::new();
    let mut pause_in = 0.0f64;
    let mut pause_out = 0.0f64;
    let mut pause_n = 0usize;
    for f in start..frames {
        if voiced[f] {
            let out_p = power(&output[f * FRAME + lag..(f + 1) * FRAME + lag]);
            frame_gains.push((f, db(out_p) - clean_db[f]));
        } else if !near_voice[f] {
            pause_in += power(&mic[f * FRAME..(f + 1) * FRAME]);
            pause_out += power(&output[f * FRAME + lag..(f + 1) * FRAME + lag]);
            pause_n += 1;
        }
    }
    let mut sorted: Vec<f64> = frame_gains.iter().map(|&(_, g)| g).collect();
    sorted.sort_by(f64::total_cmp);
    let gain_med = percentile(&sorted, 0.5);
    let gain_p10 = percentile(&sorted, 0.1);
    let gain_p90 = percentile(&sorted, 0.9);
    let vn = frame_gains.len().max(1) as f64;
    let cut6_pct = frame_gains
        .iter()
        .filter(|&&(_, g)| g < gain_med - 6.0)
        .count() as f64
        / vn
        * 100.0;
    let cut10_pct = frame_gains
        .iter()
        .filter(|&&(_, g)| g < gain_med - 10.0)
        .count() as f64
        / vn
        * 100.0;
    let mut jumps6 = 0usize;
    for pair in frame_gains.windows(2) {
        if pair[1].0 == pair[0].0 + 1 && (pair[1].1 - pair[0].1).abs() > 6.0 {
            jumps6 += 1;
        }
    }
    let minutes = (frames.saturating_sub(start) as f64 / 3000.0).max(1.0 / 60.0);
    // 5-second windows (250 frames)
    let mut win_levels = Vec::new();
    let mut w = start;
    while w + 250 <= frames {
        let mut p_sum = 0.0f64;
        let mut cnt = 0usize;
        for f in w..w + 250 {
            if voiced[f] {
                p_sum += power(&output[f * FRAME + lag..(f + 1) * FRAME + lag]);
                cnt += 1;
            }
        }
        if cnt >= 25 {
            win_levels.push(db(p_sum / cnt as f64));
        }
        w += 250;
    }
    let spread5s_db = if win_levels.len() >= 2 {
        let lo = win_levels.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = win_levels.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        hi - lo
    } else {
        0.0
    };
    let s_start = start * FRAME;
    let s_end = frames * FRAME;
    let si_sdr_db = si_sdr(&clean[s_start..s_end], &output[s_start + lag..s_end + lag]);
    let noise_left_db = if pause_n > 0 {
        db(pause_out / pause_n as f64) - db(pause_in / pause_n as f64)
    } else {
        f64::NAN
    };
    SignalMetrics {
        gain_med,
        gain_p10,
        gain_p90,
        cut6_pct,
        cut10_pct,
        jumps6_per_min: jumps6 as f64 / minutes,
        spread5s_db,
        si_sdr_db,
        noise_left_db,
    }
}

fn measure_stages(
    clean: &[f32],
    lsnrs: &[Option<f32>],
    peaks: &[f32],
    used_model: &[bool],
    tuning: DeepTuning,
    span: std::ops::Range<usize>,
    voiced_thresh_db: f64,
) -> (StageMetrics, usize) {
    let hops = span.end.min(clean.len() / BLOCK).min(lsnrs.len());
    let start = span.start.min(hops);
    let mut vals = Vec::new();
    let (mut muted, mut both, mut erb, mut bypass) = (0usize, 0usize, 0usize, 0usize);
    let (mut switches, mut clipped) = (0usize, 0usize);
    let mut prev: Option<(usize, DeepStage)> = None;
    let mut model_hops = 0usize;
    let mut total_hops = 0usize;
    for (h, &lsnr_opt) in lsnrs.iter().enumerate().take(hops).skip(start) {
        total_hops += 1;
        if used_model.get(h / 2).copied().unwrap_or(false) {
            model_hops += 1;
        }
        // `lsnrs[h]` is the encoder's estimate for the spectrum 2 hops earlier (conv_lookahead = 2).
        if h < 2 {
            continue;
        }
        let c_hop = h - 2;
        let c_db = db(power(&clean[c_hop * BLOCK..(c_hop + 1) * BLOCK]));
        if c_db <= voiced_thresh_db {
            continue;
        }
        if peaks.get(c_hop).copied().unwrap_or(0.0) > 0.9999 {
            clipped += 1;
        }
        let Some(lsnr) = lsnr_opt else {
            continue;
        };
        if !lsnr.is_finite() {
            continue;
        }
        vals.push(f64::from(lsnr));
        let st = tuning.stage(lsnr);
        match st {
            DeepStage::Muted => muted += 1,
            DeepStage::Both => both += 1,
            DeepStage::ErbOnly => erb += 1,
            DeepStage::Bypass => bypass += 1,
        }
        if let Some((ph, pst)) = prev
            && ph + 1 == h
            && pst != st
        {
            switches += 1;
        }
        prev = Some((h, st));
    }
    vals.sort_by(f64::total_cmp);
    let n = vals.len().max(1) as f64;
    let minutes = (hops.saturating_sub(start) as f64 / 6000.0).max(1.0 / 60.0);
    (
        StageMetrics {
            lsnr_med: percentile(&vals, 0.5),
            lsnr_p10: percentile(&vals, 0.1),
            muted_pct: muted as f64 / n * 100.0,
            both_pct: both as f64 / n * 100.0,
            erb_pct: erb as f64 / n * 100.0,
            bypass_pct: bypass as f64 / n * 100.0,
            switches_per_min: switches as f64 / minutes,
            clip_pct: clipped as f64 / n * 100.0,
            model_share_pct: model_hops as f64 / total_hops.max(1) as f64 * 100.0,
        },
        switches,
    )
}

#[derive(Clone, Copy)]
struct RunSpec {
    suppression: Suppression,
    echo: bool,
    tuning: DeepTuning,
    model_speech_override: Option<f32>,
    quiet_fallback_off: bool,
}

struct DeepEvalGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
    custom: bool,
}

impl DeepEvalGuard {
    fn enter(spec: RunSpec) -> Self {
        let lock = DEEP_EVAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        DEEP_WAIT_OFFLINE.store(true, Ordering::Release);
        let custom = spec.tuning != DeepTuning::CALL
            || spec.model_speech_override.is_some()
            || spec.quiet_fallback_off;
        if custom {
            *DEEP_TUNING.lock().unwrap_or_else(|e| e.into_inner()) = Some(spec.tuning);
            *MODEL_SPEECH_OVERRIDE
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = spec.model_speech_override;
            QUIET_FALLBACK_OFF.store(spec.quiet_fallback_off, Ordering::Relaxed);
        }
        Self {
            _lock: lock,
            custom,
        }
    }
}

impl Drop for DeepEvalGuard {
    fn drop(&mut self) {
        if self.custom {
            *DEEP_TUNING.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *MODEL_SPEECH_OVERRIDE
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            QUIET_FALLBACK_OFF.store(false, Ordering::Relaxed);
        }
        DEEP_WAIT_OFFLINE.store(false, Ordering::Release);
    }
}

fn run_eval(scene: &Scene, spec: RunSpec, per_minute: bool) -> (EvalResult, Vec<f32>, Vec<f32>) {
    let eval_guard = DeepEvalGuard::enter(spec);

    let chain = Chain {
        suppression: spec.suppression,
        agc: true,
        echo: spec.echo,
    };
    let prefs = chain.prefs();
    let mut processor = ready_processor(&prefs);
    processor.reset();

    let frames = scene.mic.len() / FRAME;
    let mut out_denoised = Vec::with_capacity(frames * FRAME);
    let mut out_chain = Vec::with_capacity(frames * FRAME);
    let mut lsnrs: Vec<Option<f32>> = Vec::with_capacity(frames * 2);
    let mut peaks: Vec<f32> = Vec::with_capacity(frames * 2);
    let mut used_model: Vec<bool> = Vec::with_capacity(frames);

    for f in 0..frames {
        let span = f * FRAME..(f + 1) * FRAME;
        let mut frame: Frame = scene.mic[span].try_into().unwrap();
        let probe = processor.capture_probe(&mut frame, &prefs);
        out_denoised.extend_from_slice(&probe.denoised);
        out_chain.extend_from_slice(&frame);
        match probe.lsnr {
            Some([a, b]) => {
                lsnrs.push(Some(a));
                lsnrs.push(Some(b));
            }
            None => {
                lsnrs.push(None);
                lsnrs.push(None);
            }
        }
        peaks.push(probe.model_peak[0]);
        peaks.push(probe.model_peak[1]);
        used_model.push(probe.used_model);
    }

    drop(eval_guard);

    let active_clean = active_db(&scene.clean);
    let voiced_thresh = active_clean - 20.0;
    let lag_den = exact_lag(&scene.clean, &out_denoised);
    let lag_chain = exact_lag(&scene.clean, &out_chain);
    let denoised = measure_signal(
        &scene.clean,
        &scene.mic,
        &out_denoised,
        WARMUP_FRAMES,
        frames,
        lag_den,
        voiced_thresh,
    );
    let chain_m = measure_signal(
        &scene.clean,
        &scene.mic,
        &out_chain,
        WARMUP_FRAMES,
        frames,
        lag_chain,
        voiced_thresh,
    );
    let (stages, _) = measure_stages(
        &scene.clean,
        &lsnrs,
        &peaks,
        &used_model,
        spec.tuning,
        WARMUP_FRAMES * 2..frames * 2,
        voiced_thresh,
    );

    let mut minutes = Vec::new();
    if per_minute {
        let total_mins = frames / 3000;
        for m in 0..total_mins {
            let f0 = if m == 0 { WARMUP_FRAMES } else { m * 3000 };
            let f1 = (m + 1) * 3000;
            let dm = measure_signal(
                &scene.clean,
                &scene.mic,
                &out_denoised,
                f0,
                f1,
                lag_den,
                voiced_thresh,
            );
            let cm = measure_signal(
                &scene.clean,
                &scene.mic,
                &out_chain,
                f0,
                f1,
                lag_chain,
                voiced_thresh,
            );
            let (st, sw) = measure_stages(
                &scene.clean,
                &lsnrs,
                &peaks,
                &used_model,
                spec.tuning,
                f0 * 2..f1 * 2,
                voiced_thresh,
            );
            let span_mins = (f1.saturating_sub(f0)) as f64 / 3000.0;
            minutes.push(MinuteRow {
                minute: m + 1,
                lsnr_med: st.lsnr_med,
                lsnr_p10: st.lsnr_p10,
                muted_pct: st.muted_pct,
                both_pct: st.both_pct,
                erb_pct: st.erb_pct,
                bypass_pct: st.bypass_pct,
                switches: sw,
                den_gain_med: dm.gain_med,
                den_p10: dm.gain_p10,
                den_cut6_pct: dm.cut6_pct,
                den_cut10_pct: dm.cut10_pct,
                den_jumps6: (dm.jumps6_per_min * span_mins).round() as usize,
                chain_cut6_pct: cm.cut6_pct,
                chain_cut10_pct: cm.cut10_pct,
                chain_jumps6: (cm.jumps6_per_min * span_mins).round() as usize,
                si_sdr_db: dm.si_sdr_db,
            });
        }
    }

    (
        EvalResult {
            denoised,
            chain: chain_m,
            stages,
            minutes,
        },
        out_denoised,
        out_chain,
    )
}

fn print_header() {
    println!(
        "{:<30} | {:^52} | {:^52} | {:^50}",
        "config",
        "AFTER DENOISER (no AGC)",
        "END OF CHAIN (with AGC)",
        "STAGES (voiced hops)"
    );
    println!(
        "{:<30} | {:>5} {:>5} {:>5} {:>5} {:>5} {:>5} {:>4} {:>5} {:>5} | {:>5} {:>5} {:>5} {:>5} {:>5} {:>5} {:>4} {:>5} {:>5} | {:>5} {:>4} {:>4} {:>4} {:>4} {:>6} {:>4} {:>4}",
        "",
        "med", "p10", "p90", "c>6%", "c>10", "j6/m", "sp5", "sSDR", "nLft",
        "med", "p10", "p90", "c>6%", "c>10", "j6/m", "sp5", "sSDR", "nLft",
        "lsnr", "mut%", "bth%", "erb%", "byp%", "sw/m", "clp%", "mod%"
    );
}

fn print_row(label: &str, r: &EvalResult) {
    let d = &r.denoised;
    let c = &r.chain;
    let s = &r.stages;
    println!(
        "{label:<30} | {:+5.1} {:+5.1} {:+5.1} {:5.1} {:5.1} {:5.0} {:4.1} {:+5.1} {:+5.1} | {:+5.1} {:+5.1} {:+5.1} {:5.1} {:5.1} {:5.0} {:4.1} {:+5.1} {:+5.1} | {:+5.1} {:4.1} {:4.1} {:4.1} {:4.1} {:6.0} {:4.1} {:4.0}",
        d.gain_med, d.gain_p10, d.gain_p90, d.cut6_pct, d.cut10_pct, d.jumps6_per_min, d.spread5s_db, d.si_sdr_db, d.noise_left_db,
        c.gain_med, c.gain_p10, c.gain_p90, c.cut6_pct, c.cut10_pct, c.jumps6_per_min, c.spread5s_db, c.si_sdr_db, c.noise_left_db,
        s.lsnr_med, s.muted_pct, s.both_pct, s.erb_pct, s.bypass_pct, s.switches_per_min, s.clip_pct, s.model_share_pct,
    );
}

fn print_minutes(label: &str, rows: &[MinuteRow]) {
    println!("--- per-minute: {label}");
    println!(
        "min | lsnr_med lsnr_p10 | mut%  bth%  erb%  byp% |  sw | den_med den_p10 c>6% c>10% j6 | chn c>6% c>10% j6 | sSDR"
    );
    for r in rows {
        println!(
            "{:3} | {:+8.1} {:+8.1} | {:4.1} {:5.1} {:5.1} {:5.1} | {:3} | {:+7.1} {:+7.1} {:4.1} {:5.1} {:2} | {:8.1} {:5.1} {:2} | {:+5.1}",
            r.minute,
            r.lsnr_med,
            r.lsnr_p10,
            r.muted_pct,
            r.both_pct,
            r.erb_pct,
            r.bypass_pct,
            r.switches,
            r.den_gain_med,
            r.den_p10,
            r.den_cut6_pct,
            r.den_cut10_pct,
            r.den_jumps6,
            r.chain_cut6_pct,
            r.chain_cut10_pct,
            r.chain_jumps6,
            r.si_sdr_db,
        );
    }
}

/// Previous `DeepTuning::CALL` (libDF's default SNR thresholds) kept as a baseline for reports.
const OLD_TUNING: DeepTuning = DeepTuning {
    atten_lim_db: 18.0,
    min_db_thresh: -10.0,
    max_db_erb_thresh: 30.0,
    max_db_df_thresh: 20.0,
};

fn ablation_specs(echo: bool) -> Vec<(&'static str, RunSpec)> {
    let call = OLD_TUNING;
    let all_on = DeepTuning::CALL;
    let only_df = DeepTuning {
        max_db_df_thresh: 35.0,
        ..call
    };
    let only_erb = DeepTuning {
        max_db_erb_thresh: 35.0,
        ..call
    };
    let only_min = DeepTuning {
        min_db_thresh: -15.0,
        ..call
    };
    vec![
        (
            "None",
            RunSpec {
                suppression: Suppression::None,
                echo,
                tuning: call,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "Standard",
            RunSpec {
                suppression: Suppression::Standard,
                echo,
                tuning: call,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF current (prod+qfb)",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: call,
                model_speech_override: None,
                quiet_fallback_off: false,
            },
        ),
        (
            "DF -10/30/20 boost -16",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: call,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -10/30/20 no-boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: call,
                model_speech_override: Some(-100.0),
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -15/35/35 boost -16",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: all_on,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -15/35/35 no-boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: all_on,
                model_speech_override: Some(-100.0),
                quiet_fallback_off: true,
            },
        ),
        (
            "DF only df=35 boost -16",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: only_df,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF only df=35 no-boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: only_df,
                model_speech_override: Some(-100.0),
                quiet_fallback_off: true,
            },
        ),
        (
            "DF only erb=35 boost -16",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: only_erb,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF only erb=35 no-boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: only_erb,
                model_speech_override: Some(-100.0),
                quiet_fallback_off: true,
            },
        ),
        (
            "DF only min=-15 boost -16",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: only_min,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF only min=-15 no-boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: only_min,
                model_speech_override: Some(-100.0),
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -15/35/35 lim=12 boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: DeepTuning {
                    atten_lim_db: 12.0,
                    ..all_on
                },
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -15/35/35 lim=24 boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: DeepTuning {
                    atten_lim_db: 24.0,
                    ..all_on
                },
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -15/35/35 lim=100 boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: DeepTuning {
                    atten_lim_db: 100.0,
                    ..all_on
                },
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -10/30/20 lim=12 boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: DeepTuning {
                    atten_lim_db: 12.0,
                    ..call
                },
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -10/30/20 lim=24 boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: DeepTuning {
                    atten_lim_db: 24.0,
                    ..call
                },
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -10/30/20 lim=100 boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: DeepTuning {
                    atten_lim_db: 100.0,
                    ..call
                },
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
    ]
}

/// Full ablation table across levels (-50, -40, -26, -12 dBFS) and rooms (quiet, -60, -50,
/// and loud steady -52 dBFS room with quiet speech). Set `DEEP_LAB_SECONDS` to override duration (default 60 s).
#[test]
#[ignore = "measurement report; prints ablation table"]
fn report_ablation() {
    let seconds: f32 = std::env::var("DEEP_LAB_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60.0);
    let echo = std::env::var("DEEP_LAB_ECHO")
        .ok()
        .is_none_or(|v| v != "0");
    let specs = ablation_specs(echo);
    let cases: Vec<(String, Scene)> = vec![
        (
            format!("fixture -50 dBFS, quiet ({seconds}s)"),
            scene(-50.0, true, None, false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -40 dBFS, quiet ({seconds}s)"),
            scene(-40.0, true, None, false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -26 dBFS, quiet ({seconds}s)"),
            scene(-26.0, true, None, false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -12 dBFS, quiet ({seconds}s)"),
            scene(-12.0, true, None, false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -40 dBFS, -60 room ({seconds}s)"),
            scene(-40.0, true, Some(-60.0), false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -26 dBFS, -60 room ({seconds}s)"),
            scene(-26.0, true, Some(-60.0), false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -26 dBFS, -50 room ({seconds}s)"),
            scene(-26.0, true, Some(-50.0), false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -12 dBFS, -50 room ({seconds}s)"),
            scene(-12.0, true, Some(-50.0), false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -45 dBFS, -52 room ({seconds}s)"),
            scene(-45.0, true, Some(-52.0), false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -40 dBFS, -52 room ({seconds}s)"),
            scene(-40.0, true, Some(-52.0), false, Far::Nobody, seconds),
        ),
    ];
    for (title, sc) in &cases {
        println!("\n=== {title}");
        print_header();
        for (label, spec) in &specs {
            let (res, _, _) = run_eval(sc, *spec, false);
            print_row(label, &res);
        }
    }
}

/// Ten-minute per-minute measurement across voices (fixture, optional single WAV via `DEEP_LAB_WAV`,
/// and optional VoiceBank-DEMAND corpus via `DEEP_LAB_CORPUS`).
#[test]
#[ignore = "measurement report; prints 10-minute per-minute figures"]
fn report_long_call() {
    let minutes: f32 = std::env::var("DEEP_LAB_MINUTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10.0);
    let seconds = minutes * 60.0;
    let call = OLD_TUNING;
    let all_on = DeepTuning::CALL;
    let echo = std::env::var("DEEP_LAB_ECHO")
        .ok()
        .is_some_and(|v| v == "1");
    let configs = [
        (
            "Standard",
            RunSpec {
                suppression: Suppression::Standard,
                echo,
                tuning: call,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -10/30/20 boost -16",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: call,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -10/30/20 no-boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: call,
                model_speech_override: Some(-100.0),
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -15/35/35 boost -16",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: all_on,
                model_speech_override: None,
                quiet_fallback_off: true,
            },
        ),
        (
            "DF -15/35/35 no-boost",
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo,
                tuning: all_on,
                model_speech_override: Some(-100.0),
                quiet_fallback_off: true,
            },
        ),
    ];

    let mut scenes: Vec<(String, Scene)> = vec![
        (
            format!("fixture -26 dBFS quiet ({minutes}m)"),
            scene(-26.0, true, None, false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -26 dBFS -50 room ({minutes}m)"),
            scene(-26.0, true, Some(-50.0), false, Far::Nobody, seconds),
        ),
        (
            format!("fixture -12 dBFS quiet ({minutes}m)"),
            scene(-12.0, true, None, false, Far::Nobody, seconds),
        ),
    ];
    if let Ok(wav_path) = std::env::var("DEEP_LAB_WAV") {
        let (raw, sr) = read_wav_mono(Path::new(&wav_path)).expect("read DEEP_LAB_WAV");
        assert_eq!(sr, RATE as u32);
        scenes.push((
            format!("wav -26 dBFS quiet ({minutes}m)"),
            build_scene_from_clean(&raw, -26.0, true, None, seconds),
        ));
        scenes.push((
            format!("wav -26 dBFS -50 room ({minutes}m)"),
            build_scene_from_clean(&raw, -26.0, true, Some(-50.0), seconds),
        ));
    }
    if let Ok(corpus) = std::env::var("DEEP_LAB_CORPUS") {
        let dir = Path::new(&corpus);
        for speaker in ["p232", "p257"] {
            if let Ok(sc) = load_voicebank_speaker(dir, speaker, seconds, Some(-26.0)) {
                scenes.push((format!("VB {speaker} noisy -26 dBFS ({minutes}m)"), sc));
            }
            if let Ok(mut sc) = load_voicebank_speaker(dir, speaker, seconds, Some(-26.0)) {
                // Clean voice only (quiet room) to check clean-voice drift over 10 min.
                sc.mic = sc.clean.clone();
                scenes.push((format!("VB {speaker} clean -26 dBFS ({minutes}m)"), sc));
            }
        }
    }

    for (title, sc) in &scenes {
        println!("\n=== LONG CALL: {title}");
        print_header();
        for (label, spec) in &configs {
            let (res, _, _) = run_eval(sc, *spec, true);
            print_row(label, &res);
            if spec.suppression == Suppression::DeepFilterNet {
                print_minutes(label, &res.minutes);
            }
        }
    }
}

/// Direct `DfTract` drift isolation over 10+ minutes: compares continuous run, resetting only
/// `DFState` feature normalisation states in pauses, and full `fresh.clone()` reset in pauses.
#[test]
#[ignore = "measurement report; isolates long-stream drift in libDF"]
fn report_drift_isolation() {
    let minutes: usize = std::env::var("DEEP_LAB_MINUTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let seconds = (minutes * 60) as f32;
    let base = if let Ok(corpus) = std::env::var("DEEP_LAB_CORPUS") {
        load_voicebank_speaker(Path::new(&corpus), "p232", seconds, Some(-26.0))
            .map(|mut sc| {
                sc.mic = sc.clean.clone();
                sc
            })
            .unwrap_or_else(|_| scene(-26.0, false, None, false, Far::Nobody, seconds))
    } else {
        scene(-26.0, false, None, false, Far::Nobody, seconds)
    };
    let active_clean = active_db(&base.clean);
    let voiced_thresh = active_clean - 20.0;
    let hops = base.mic.len() / BLOCK;

    let call = OLD_TUNING;
    let all_on = DeepTuning::CALL;

    #[derive(Clone, Copy)]
    enum ResetMode {
        Never,
        NormOnlyInPause,
        FullInPause,
    }

    for (label, tuning, reset_mode, input_gain_db) in [
        ("clean -26, -10/30/20, never", call, ResetMode::Never, 0.0f32),
        ("clean -26, -15/35/35, never", all_on, ResetMode::Never, 0.0),
        (
            "clean -26+16dB, -10/30/20, never",
            call,
            ResetMode::Never,
            16.0,
        ),
        (
            "clean -26+16dB, -15/35/35, never",
            all_on,
            ResetMode::Never,
            16.0,
        ),
        (
            "clean -26, -10/30/20, norm-reset/30s",
            call,
            ResetMode::NormOnlyInPause,
            0.0,
        ),
        (
            "clean -26, -10/30/20, full-reset/30s",
            call,
            ResetMode::FullInPause,
            0.0,
        ),
        (
            "clean -26, -15/35/35, full-reset/30s",
            all_on,
            ResetMode::FullInPause,
            0.0,
        ),
    ] {
        let params = df::tract::RuntimeParams::default_with_ch(1)
            .with_atten_lim(tuning.atten_lim_db)
            .with_thresholds(
                tuning.min_db_thresh,
                tuning.max_db_erb_thresh,
                tuning.max_db_df_thresh,
            );
        let mut model = df::tract::DfTract::new(df::tract::DfParams::default(), &params).unwrap();
        let fresh = model.clone();
        let delay = model.fft_size - model.hop_size + model.lookahead * model.hop_size;
        let scale = 10f32.powf(input_gain_db / 20.0);
        let mut out = vec![0.0f32; hops * BLOCK];
        let mut lsnrs = vec![None; hops];
        let mut quiet_run = 0usize;
        let mut since_reset = 0usize;
        for h in 0..hops {
            let block = &base.mic[h * BLOCK..(h + 1) * BLOCK];
            let c_db = db(power(&base.clean[h * BLOCK..(h + 1) * BLOCK]));
            if c_db < voiced_thresh - 20.0 {
                quiet_run += 1;
            } else {
                quiet_run = 0;
            }
            since_reset += 1;
            if since_reset >= 3000 && quiet_run >= 20 {
                match reset_mode {
                    ResetMode::Never => {}
                    ResetMode::NormOnlyInPause => {
                        let nb_df = model.nb_df;
                        model.df_states[0].init_norm_states(nb_df);
                        since_reset = 0;
                    }
                    ResetMode::FullInPause => {
                        model = fresh.clone();
                        since_reset = 0;
                    }
                }
            }
            let input: [f32; BLOCK] = std::array::from_fn(|i| block[i] * scale);
            let mut enhanced = [0.0f32; BLOCK];
            let noisy = ndarray::ArrayView2::from_shape((1, BLOCK), &input[..]).unwrap();
            let enh = ndarray::ArrayViewMut2::from_shape((1, BLOCK), &mut enhanced[..]).unwrap();
            let lsnr = model.process(noisy, enh).unwrap();
            lsnrs[h] = Some(lsnr);
            for (dst, &v) in out[h * BLOCK..(h + 1) * BLOCK].iter_mut().zip(&enhanced) {
                *dst = v / scale;
            }
        }
        println!("\n=== DRIFT: {label}");
        println!(
            "min | lsnr_med lsnr_p10 | mut%  bth%  erb%  byp% |  sw | gain_med p10   c>6% c>10% j6 | sSDR"
        );
        for m in 0..minutes {
            let f0 = if m == 0 { WARMUP_FRAMES } else { m * 3000 };
            let f1 = (m + 1) * 3000;
            let sm = measure_signal(&base.clean, &base.mic, &out, f0, f1, delay, voiced_thresh);
            let used = vec![true; hops / 2];
            let peaks = vec![0.0f32; hops];
            let (st, sw) = measure_stages(
                &base.clean,
                &lsnrs,
                &peaks,
                &used,
                tuning,
                f0 * 2..f1 * 2,
                voiced_thresh,
            );
            let span_mins = (f1.saturating_sub(f0)) as f64 / 3000.0;
            println!(
                "{:3} | {:+8.1} {:+8.1} | {:4.1} {:5.1} {:5.1} {:5.1} | {:3} | {:+8.1} {:+5.1} {:4.1} {:5.1} {:2} | {:+5.1}",
                m + 1,
                st.lsnr_med,
                st.lsnr_p10,
                st.muted_pct,
                st.both_pct,
                st.erb_pct,
                st.bypass_pct,
                sw,
                sm.gain_med,
                sm.gain_p10,
                sm.cut6_pct,
                sm.cut10_pct,
                (sm.jumps6_per_min * span_mins).round() as usize,
                sm.si_sdr_db,
            );
        }
    }
}

/// Real VoiceBank-DEMAND corpus report (requires `DEEP_LAB_CORPUS` pointing to unzipped folder
/// containing `clean_testset_wav` and `noisy_testset_wav`).
#[test]
#[ignore = "measurement report; requires DEEP_LAB_CORPUS"]
fn report_voicebank() {
    let corpus = std::env::var("DEEP_LAB_CORPUS").expect("set DEEP_LAB_CORPUS");
    let dir = Path::new(&corpus);
    let minutes: f32 = std::env::var("DEEP_LAB_MINUTES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2.0);
    let seconds = minutes * 60.0;
    let echo = std::env::var("DEEP_LAB_ECHO")
        .ok()
        .is_some_and(|v| v == "1");
    let specs = ablation_specs(echo);
    for speaker in ["p232", "p257"] {
        for (tag, level) in [
            ("-50 dBFS", Some(-50.0)),
            ("-40 dBFS", Some(-40.0)),
            ("-26 dBFS", Some(-26.0)),
            ("-12 dBFS", Some(-12.0)),
        ] {
            let sc = load_voicebank_speaker(dir, speaker, seconds, level)
                .expect("load voicebank speaker");
            println!("\n=== VoiceBank {speaker} noisy {tag} ({minutes}m, echo={echo})");
            print_header();
            for (label, spec) in &specs {
                let (res, _, _) = run_eval(&sc, *spec, false);
                print_row(label, &res);
            }
        }
    }
}

/// Release timing comparison: per-20 ms frame processing time (mean, p99, max) of `DfTract`
/// with current thresholds vs always-both (-15/35/35).
#[test]
#[ignore = "measurement report; run with --release"]
fn report_timing() {
    let sc = scene(-26.0, true, Some(-50.0), false, Far::Nobody, 30.0);
    let silence = vec![0.0005f32; sc.mic.len()];
    let call = OLD_TUNING;
    let all_on = DeepTuning::CALL;
    for (sig_name, sig) in [("speech -26 / -50 room", &sc.mic), ("low noise pause", &silence)] {
        for (label, tuning) in [("current -10/30/20", call), ("all-on -15/35/35", all_on)] {
            let params = df::tract::RuntimeParams::default_with_ch(1)
                .with_atten_lim(tuning.atten_lim_db)
                .with_thresholds(
                    tuning.min_db_thresh,
                    tuning.max_db_erb_thresh,
                    tuning.max_db_df_thresh,
                );
            let mut model =
                df::tract::DfTract::new(df::tract::DfParams::default(), &params).unwrap();
            let mut times_us = Vec::with_capacity(sig.len() / FRAME);
            for frame in sig.as_chunks::<FRAME>().0 {
                let started = std::time::Instant::now();
                for block in frame.as_chunks::<BLOCK>().0 {
                    let mut out = [0.0f32; BLOCK];
                    let noisy = ndarray::ArrayView2::from_shape((1, BLOCK), &block[..]).unwrap();
                    let enh = ndarray::ArrayViewMut2::from_shape((1, BLOCK), &mut out[..]).unwrap();
                    let _ = model.process(noisy, enh).unwrap();
                }
                times_us.push(started.elapsed().as_micros() as f64);
            }
            // Skip first 10 warm-up frames.
            let mut sample = times_us[10..].to_vec();
            sample.sort_by(f64::total_cmp);
            let mean = sample.iter().sum::<f64>() / sample.len() as f64;
            let p50 = percentile(&sample, 0.5);
            let p99 = percentile(&sample, 0.99);
            let max = sample.last().copied().unwrap_or(0.0);
            let cpu_pct = mean / 20_000.0 * 100.0;
            println!(
                "{sig_name:<24} | {label:<18} | mean {:6.0} us ({:4.1}% of 20ms) p50 {:6.0} us p99 {:6.0} us max {:6.0} us",
                mean, cpu_pct, p50, p99, max
            );
        }
    }
}

/// Exports 30 s before/after WAVs (clean, mic, Standard, old DF, new DF; two voices)
/// into the folder given by `DEEP_LAB_WAV_OUT`.
#[test]
#[ignore = "writes WAV files for listening inspection"]
fn export_wavs() {
    let out_dir = PathBuf::from(std::env::var("DEEP_LAB_WAV_OUT").expect("set DEEP_LAB_WAV_OUT"));
    let old = DeepTuning {
        atten_lim_db: 18.0,
        min_db_thresh: -10.0,
        max_db_erb_thresh: 30.0,
        max_db_df_thresh: 20.0,
    };
    let current = DeepTuning::CALL;
    let voices: Vec<(String, Scene)> = if let Ok(corpus) = std::env::var("DEEP_LAB_CORPUS") {
        let dir = Path::new(&corpus);
        vec![
            (
                "vb_p232".into(),
                load_voicebank_speaker(dir, "p232", 30.0, Some(-26.0)).expect("load p232"),
            ),
            (
                "vb_p257".into(),
                load_voicebank_speaker(dir, "p257", 30.0, Some(-26.0)).expect("load p257"),
            ),
        ]
    } else {
        vec![
            (
                "fixture_m26_n50".into(),
                scene(-26.0, true, Some(-50.0), false, Far::Nobody, 30.0),
            ),
            (
                "fixture_m12_quiet".into(),
                scene(-12.0, true, None, false, Far::Nobody, 30.0),
            ),
        ]
    };

    for (name, sc) in &voices {
        write_wav_mono(&out_dir.join(format!("{name}_clean.wav")), &sc.clean, RATE as u32)
            .unwrap();
        write_wav_mono(&out_dir.join(format!("{name}_mic.wav")), &sc.mic, RATE as u32).unwrap();
        let (_, _, std_out) = run_eval(
            sc,
            RunSpec {
                suppression: Suppression::Standard,
                echo: true,
                tuning: old,
                model_speech_override: None,
                quiet_fallback_off: false,
            },
            false,
        );
        write_wav_mono(
            &out_dir.join(format!("{name}_standard.wav")),
            &std_out,
            RATE as u32,
        )
        .unwrap();
        let (_, _, old_out) = run_eval(
            sc,
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo: true,
                tuning: old,
                model_speech_override: Some(-16.0),
                quiet_fallback_off: false,
            },
            false,
        );
        write_wav_mono(&out_dir.join(format!("{name}_old.wav")), &old_out, RATE as u32).unwrap();
        let (_, _, new_out) = run_eval(
            sc,
            RunSpec {
                suppression: Suppression::DeepFilterNet,
                echo: true,
                tuning: current,
                model_speech_override: None,
                quiet_fallback_off: false,
            },
            false,
        );
        write_wav_mono(&out_dir.join(format!("{name}_new.wav")), &new_out, RATE as u32).unwrap();
    }
    println!("Wrote WAVs to {}", out_dir.display());
}

/// On clean loud speech, DeepFilterNet runs both stages on every voiced hop without switching treatments, and the
/// tally counters record only `Both` hops. With the old `-10 / 30 / 20` thresholds, voiced hops switched treatments
/// ~100 times/min and dropped into `ErbOnly` / `Muted` / `Bypass`.
#[test]
fn deepfilternet_never_flips_stages_on_clean_loud_speech() {
    let sc = scene(-12.0, false, None, false, Far::Nobody, 12.0);
    let before: [u64; 4] = std::array::from_fn(|i| DEEP_STAGE_HOPS[i].load(Ordering::Relaxed));
    let (res, _, _) = run_eval(
        &sc,
        RunSpec {
            suppression: Suppression::DeepFilterNet,
            echo: false,
            tuning: DeepTuning::CALL,
            model_speech_override: None,
            quiet_fallback_off: false,
        },
        false,
    );
    let delta: [u64; 4] = std::array::from_fn(|i| {
        DEEP_STAGE_HOPS[i]
            .load(Ordering::Relaxed)
            .saturating_sub(before[i])
    });
    assert_eq!(
        res.stages.switches_per_min, 0.0,
        "voiced hops switched stages: {:?}",
        res.stages
    );
    assert_eq!(res.stages.muted_pct, 0.0, "{:?}", res.stages);
    assert_eq!(res.stages.erb_pct, 0.0, "{:?}", res.stages);
    assert_eq!(res.stages.bypass_pct, 0.0, "{:?}", res.stages);
    assert!(res.stages.both_pct > 99.9, "{:?}", res.stages);
    assert!(delta[DeepStage::Both as usize] >= 1000, "{delta:?}");
    assert_eq!(delta[DeepStage::Muted as usize], 0, "{delta:?}");
    assert_eq!(delta[DeepStage::ErbOnly as usize], 0, "{delta:?}");
    assert_eq!(delta[DeepStage::Bypass as usize], 0, "{delta:?}");
}

/// Over noisy speech, DeepFilterNet keeps voiced gain steady (few frame-to-frame jumps, no stage switching, high
/// SI-SDR) while removing more noise in pauses than Standard. With the old `-10 / 30 / 20` thresholds, voiced hops
/// switched stages >100 times/min, frame-to-frame >6 dB jumps exceeded 45/min, and SI-SDR dropped below +6 dB.
#[test]
fn deepfilternet_keeps_voiced_gain_steady_and_suppresses_pause_noise() {
    let sc = scene(-26.0, false, Some(-50.0), false, Far::Nobody, 20.0);
    let (std_res, _, _) = run_eval(
        &sc,
        RunSpec {
            suppression: Suppression::Standard,
            echo: false,
            tuning: DeepTuning::CALL,
            model_speech_override: None,
            quiet_fallback_off: false,
        },
        false,
    );
    let (df_res, _, _) = run_eval(
        &sc,
        RunSpec {
            suppression: Suppression::DeepFilterNet,
            echo: false,
            tuning: DeepTuning::CALL,
            model_speech_override: None,
            quiet_fallback_off: false,
        },
        false,
    );
    assert_eq!(df_res.stages.switches_per_min, 0.0, "{:?}", df_res.stages);
    assert!(
        df_res.denoised.jumps6_per_min <= 20.0,
        "too many >6 dB voiced jumps after denoiser: {:?}",
        df_res.denoised
    );
    assert!(
        df_res.chain.jumps6_per_min <= 20.0,
        "too many >6 dB voiced jumps at end of chain: {:?}",
        df_res.chain
    );
    assert!(
        df_res.denoised.gain_med > -2.5,
        "median voiced gain dropped too far: {:?}",
        df_res.denoised
    );
    assert!(
        df_res.denoised.si_sdr_db > 10.0,
        "SI-SDR degraded: {:?}",
        df_res.denoised
    );
    assert!(
        df_res.denoised.noise_left_db <= std_res.denoised.noise_left_db - 2.0,
        "pause noise not suppressed better than Standard: df={:?} std={:?}",
        df_res.denoised,
        std_res.denoised
    );
    assert!(
        df_res.chain.noise_left_db <= std_res.chain.noise_left_db,
        "end-of-chain pause noise worse than Standard: df={:?} std={:?}",
        df_res.chain,
        std_res.chain
    );
}

#[test]
#[ignore = "measurement report; sweeps min_db_thresh with 35/35"]
fn report_min_thresh() {
    use crate::capture_lab;
    use crate::gate::Tuning;
    let sc12 = scene(-12.0, true, None, false, Far::Nobody, 30.0);
    let std12 = capture_lab::run(
        &sc12,
        Chain {
            suppression: Suppression::Standard,
            ..Chain::DEFAULTS
        },
        Far::Nobody,
        Tuning::default(),
    );
    println!("capture_lab -12, none Standard: noise_left={:+.2} dB", std12.noise_left_db);
    for min_t in [-15.0f32, -14.9, -14.5, -14.0, -13.0, -12.0, -10.0] {
        let t = DeepTuning {
            atten_lim_db: 18.0,
            min_db_thresh: min_t,
            max_db_erb_thresh: 35.0,
            max_db_df_thresh: 35.0,
        };
        *DEEP_TUNING.lock().unwrap() = Some(t);
        let o = capture_lab::run(&sc12, Chain::DEFAULTS, Far::Nobody, Tuning::default());
        *DEEP_TUNING.lock().unwrap() = None;
        println!(
            "min={min_t:+5.1}: -12 none noise_left={:+.2} dips={:2} ({:4.1}%) surges={}",
            o.noise_left_db,
            o.dips,
            o.dip_share * 100.0,
            o.surges
        );
    }
    if let Ok(corpus) = std::env::var("DEEP_LAB_CORPUS") {
        let dir = Path::new(&corpus);
        for spk in ["p232", "p257"] {
            let sc = load_voicebank_speaker(dir, spk, 60.0, Some(-26.0)).unwrap();
            println!("\n=== VB {spk} -26 dBFS (60s) min_db_thresh sweep (erb=35, df=35)");
            print_header();
            for min_t in [-15.0f32, -14.9, -14.5, -14.0, -13.0, -12.0, -10.0] {
                let t = DeepTuning {
                    atten_lim_db: 18.0,
                    min_db_thresh: min_t,
                    max_db_erb_thresh: 35.0,
                    max_db_df_thresh: 35.0,
                };
                let (res, _, _) = run_eval(
                    &sc,
                    RunSpec {
                        suppression: Suppression::DeepFilterNet,
                        echo: false,
                        tuning: t,
                        model_speech_override: None,
                        quiet_fallback_off: true,
                    },
                    false,
                );
                print_row(&format!("min={min_t:+5.1}/35/35"), &res);
            }
        }
    }
}

/// Reproduces the real user log case (`logs/blex2/gravecord-voice-1797547611.log`):
/// speech at -34 dBFS, quiet room floor at -57 dBFS, echo off, AGC off, 2 minutes,
/// measuring the 5 s window spread of speech gain (both `SendTally`-style `chain_gain_db`
/// through the real voice gate and voiced `out_db - clean_db`), compared against Standard.
#[test]
#[ignore = "measurement report; reproduces user log blex2 (-34 dBFS, -57 room, echo=off, agc=off, 2m)"]
fn report_user_log_case() {
    use crate::gate::Gate;
    let seconds = 120.0f32;
    let mut voices: Vec<(String, Scene)> = vec![(
        "fixture".into(),
        scene(-34.0, true, Some(-57.0), false, Far::Nobody, seconds),
    )];
    if let Ok(wav_path) = std::env::var("DEEP_LAB_WAV") {
        let (raw, sr) = read_wav_mono(Path::new(&wav_path)).expect("read DEEP_LAB_WAV");
        assert_eq!(sr, RATE as u32);
        voices.push((
            "freesound".into(),
            build_scene_from_clean(&raw, -34.0, false, Some(-57.0), seconds),
        ));
    }
    if let Ok(corpus) = std::env::var("DEEP_LAB_CORPUS") {
        let dir = Path::new(&corpus);
        for spk in ["p232", "p257"] {
            if let Ok(raw_sc) = load_voicebank_speaker(dir, spk, seconds, Some(-34.0)) {
                let len = raw_sc.clean.len();
                let room = background(len, -57.0, 17);
                let mic: Vec<f32> = raw_sc
                    .clean
                    .iter()
                    .zip(&room)
                    .map(|(c, n)| c + n)
                    .collect();
                voices.push((
                    format!("VB_{spk}"),
                    Scene {
                        clean: raw_sc.clean,
                        mic,
                        far: vec![0.0; len],
                    },
                ));
            }
        }
    }

    let configs = [
        ("None", Suppression::None, OLD_TUNING, None, false),
        ("Standard", Suppression::Standard, OLD_TUNING, None, false),
        (
            "DF old -10/30/20 (0.6.1)",
            Suppression::DeepFilterNet,
            OLD_TUNING,
            None,
            false,
        ),
        (
            "DF new -15/35/35 boost-16",
            Suppression::DeepFilterNet,
            DeepTuning::CALL,
            None,
            false,
        ),
        (
            "DF new -15/35/35 no-boost",
            Suppression::DeepFilterNet,
            DeepTuning::CALL,
            Some(-100.0),
            true,
        ),
    ];

    for (vname, sc) in &voices {
        println!("\n=== USER LOG CASE ({vname}): speech -34 dBFS, -57 dBFS room, echo=off, agc=off, 2m");
        println!(
            "{:<26} | {:>16} {:>6} | {:>16} {:>6} | {:>5} {:>5} {:>5} {:>5} {:>5} {:>5} | {:>4} {:>4} {:>4} {:>4} {:>5} {:>4}",
            "config",
            "tally5s min..max",
            "sprd",
            "voic5s min..max",
            "sprd",
            "med",
            "p10",
            "c>6%",
            "j6/m",
            "sSDR",
            "nLft",
            "mut%",
            "bth%",
            "erb%",
            "byp%",
            "sw/m",
            "clp%"
        );
        let active_clean = active_db(&sc.clean);
        let voiced_thresh = active_clean - 20.0;
        let frames = sc.mic.len() / FRAME;
        for &(label, suppression, tuning, speech_ovr, qfb_off) in &configs {
            *DEEP_TUNING.lock().unwrap_or_else(|e| e.into_inner()) = Some(tuning);
            *MODEL_SPEECH_OVERRIDE
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = speech_ovr;
            QUIET_FALLBACK_OFF.store(qfb_off, Ordering::Relaxed);

            let prefs = Chain {
                suppression,
                agc: false,
                echo: false,
            }
            .prefs();
            let mut processor = ready_processor(&prefs);
            processor.reset();
            let mut gate = Gate::new();

            let mut out = Vec::with_capacity(frames * FRAME);
            let mut lsnrs: Vec<Option<f32>> = Vec::with_capacity(frames * 2);
            let mut peaks: Vec<f32> = Vec::with_capacity(frames * 2);
            let mut used_model: Vec<bool> = Vec::with_capacity(frames);
            // Per 5 s window (250 frames), matching `SendTally::log`:
            let mut tally_gains = Vec::new();
            let (mut w_in, mut w_out, mut w_open) = (0.0f64, 0.0f64, 0usize);

            for f in 0..frames {
                let span = f * FRAME..(f + 1) * FRAME;
                let before: Frame = sc.mic[span].try_into().unwrap();
                let mut frame = before;
                let probe = processor.capture_probe(&mut frame, &prefs);
                let (_, open) = gate.update(&frame, &prefs);
                out.extend_from_slice(&frame);
                match probe.lsnr {
                    Some([a, b]) => {
                        lsnrs.push(Some(a));
                        lsnrs.push(Some(b));
                    }
                    None => {
                        lsnrs.push(None);
                        lsnrs.push(None);
                    }
                }
                peaks.push(probe.model_peak[0]);
                peaks.push(probe.model_peak[1]);
                used_model.push(probe.used_model);
                if open {
                    w_in += before.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>();
                    w_out += frame.iter().map(|s| f64::from(*s) * f64::from(*s)).sum::<f64>();
                    w_open += 1;
                }
                if (f + 1) % 250 == 0 {
                    // Skip first 15 s (3 windows) like the user log's initial Standard settle.
                    if (f + 1) > 750 && w_open >= 25 && w_in > 0.0 {
                        tally_gains.push(db(w_out / w_in));
                    }
                    (w_in, w_out, w_open) = (0.0, 0.0, 0);
                }
            }

            *DEEP_TUNING.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *MODEL_SPEECH_OVERRIDE
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            QUIET_FALLBACK_OFF.store(false, Ordering::Relaxed);

            let lag = exact_lag(&sc.clean, &out);
            let sm = measure_signal(&sc.clean, &sc.mic, &out, 750, frames, lag, voiced_thresh);
            let (st, _) = measure_stages(
                &sc.clean,
                &lsnrs,
                &peaks,
                &used_model,
                tuning,
                1500..frames * 2,
                voiced_thresh,
            );
            // Per 5 s window voiced speech gain (out_db - clean_db over voiced frames in each 5 s window).
            let mut voiced_win_gains = Vec::new();
            let valid_frames = frames.min(out.len().saturating_sub(lag) / FRAME);
            let mut w = 750usize;
            while w + 250 <= valid_frames {
                let (mut cp, mut op, mut cnt) = (0.0f64, 0.0f64, 0usize);
                for f in w..w + 250 {
                    let c = power(&sc.clean[f * FRAME..(f + 1) * FRAME]);
                    if db(c) > voiced_thresh {
                        cp += c;
                        op += power(&out[f * FRAME + lag..(f + 1) * FRAME + lag]);
                        cnt += 1;
                    }
                }
                if cnt >= 25 && cp > 0.0 {
                    voiced_win_gains.push(db(op / cp));
                }
                w += 250;
            }
            let min_max = |v: &[f64]| -> (f64, f64, f64) {
                if v.is_empty() {
                    return (f64::NAN, f64::NAN, f64::NAN);
                }
                let lo = v.iter().copied().fold(f64::INFINITY, f64::min);
                let hi = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                (lo, hi, hi - lo)
            };
            let (t_lo, t_hi, t_sp) = min_max(&tally_gains);
            let (v_lo, v_hi, v_sp) = min_max(&voiced_win_gains);
            println!(
                "{label:<26} | {:+6.1}..{:+6.1}   {:5.2} | {:+6.1}..{:+6.1}   {:5.2} | {:+5.1} {:+5.1} {:5.1} {:5.0} {:+5.1} {:+5.1} | {:4.1} {:4.1} {:4.1} {:4.1} {:5.0} {:4.1}",
                t_lo,
                t_hi,
                t_sp,
                v_lo,
                v_hi,
                v_sp,
                sm.gain_med,
                sm.gain_p10,
                sm.cut6_pct,
                sm.jumps6_per_min,
                sm.si_sdr_db,
                sm.noise_left_db,
                st.muted_pct,
                st.both_pct,
                st.erb_pct,
                st.bypass_pct,
                st.switches_per_min,
                st.clip_pct,
            );
            if suppression == Suppression::DeepFilterNet && !qfb_off {
                let series: Vec<String> = tally_gains.iter().map(|g| format!("{g:+.1}")).collect();
                println!("   5s tally chain_gain_db: {}", series.join(" "));
            }
        }
    }
}
