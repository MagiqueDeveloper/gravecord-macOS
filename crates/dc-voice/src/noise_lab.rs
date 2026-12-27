//! Recorded scenes through the send chain: people talking, typing, fans, whatever the WAV files hold.
use crate::Frame;
use crate::capture_lab::Chain;
use crate::process::Suppression;
use crate::speech_lab::{FRAME, ready_processor};
use std::path::{Path, PathBuf};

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

/// Runs every `*_mic.wav` (48 kHz) of `NOISE_LAB_SCENES` through the send chain with each noise suppression choice
/// and writes, to `NOISE_LAB_OUT`, the sound after noise suppression (`_ns.wav`), what is sent (`_sent.wav`, silence
/// while the gate is closed) and what the network told the gate for every 10 ms (`_speech.f32`).
#[test]
#[ignore = "measurement; needs NOISE_LAB_SCENES and NOISE_LAB_OUT"]
fn export_scenes() {
    let scenes = PathBuf::from(std::env::var("NOISE_LAB_SCENES").expect("set NOISE_LAB_SCENES"));
    let out = PathBuf::from(std::env::var("NOISE_LAB_OUT").expect("set NOISE_LAB_OUT"));
    let mut names: Vec<_> = std::fs::read_dir(&scenes)
        .expect("the scenes folder")
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter_map(|name| Some(name.strip_suffix("_mic.wav")?.to_owned()))
        .collect();
    names.sort();
    for name in names {
        let (mic, rate) = read_wav_mono(&scenes.join(format!("{name}_mic.wav"))).unwrap();
        assert_eq!(rate, 48_000);
        for (tag, suppression) in [
            ("net", Suppression::Dpdfnet),
            ("std", Suppression::Standard),
            ("none", Suppression::None),
        ] {
            let prefs = Chain {
                suppression,
                ..Chain::DEFAULTS
            }
            .prefs();
            let mut processor = ready_processor(&prefs);
            processor.reset();
            let mut gate = crate::gate::Gate::new();
            let (mut denoised, mut sent, mut heard) = (Vec::new(), Vec::new(), Vec::new());
            for chunk in mic.as_chunks::<FRAME>().0 {
                let mut frame: Frame = *chunk;
                let (clean, speech) = processor.capture_probe(&mut frame, &prefs);
                let (_, open) = gate.update(&frame, &prefs, speech);
                denoised.extend_from_slice(&clean);
                heard.extend(speech.unwrap_or_default().iter().flat_map(|s| s.to_le_bytes()));
                sent.extend(frame.iter().map(|s| if open { *s } else { 0.0 }));
            }
            write_wav_mono(&out.join(format!("{name}_{tag}_ns.wav")), &denoised, rate).unwrap();
            write_wav_mono(&out.join(format!("{name}_{tag}_sent.wav")), &sent, rate).unwrap();
            std::fs::write(out.join(format!("{name}_{tag}_speech.f32")), heard).unwrap();
        }
    }
}
