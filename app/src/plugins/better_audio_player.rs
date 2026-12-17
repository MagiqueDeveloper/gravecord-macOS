//! BetterAudioPlayer (Equicord `src/equicordplugins/betterAudioPlayer.desktop`, GPL-3.0-or-later): the oscilloscope and
//! spectrograph drawn over an audio player. The original routes the `<audio>` element through a Web Audio
//! `AnalyserNode` (`fftSize` 2048) and draws its byte time-domain and frequency data on a canvas every animation frame
//! while the player plays. Here the player's decoded samples are at hand, so [`Analyser`] is that node over them: the
//! window ending at the heard position, its defaults (Blackman window, smoothing 0.8, -100 to -30 dB) and its byte
//! scaling, as the Web Audio specification gives them. [`scope`] and [`bars`] are the original's `drawOscilloscope`
//! and `drawSpectrograph` as shapes. Not part of the pinned client.

use realfft::RealFftPlanner;
use realfft::num_complex::Complex;
use std::sync::Arc;

/// `analyser.fftSize`.
pub(crate) const FFT_SIZE: usize = 2048;
/// `analyser.frequencyBinCount`: the length of both byte arrays the original draws.
pub(crate) const BINS: usize = FFT_SIZE / 2;
/// The `AnalyserNode` defaults: `smoothingTimeConstant`, `minDecibels`, `maxDecibels`.
const SMOOTHING: f32 = 0.8;
const MIN_DB: f32 = -100.;
const MAX_DB: f32 = -30.;

/// A colour setting: `"R, G, B"` (each 0 to 255) or `#RRGGBB`, as the original's `validateColor` takes it. The original
/// rewrites a hex value into `"R, G, B"` when it is typed and puts the default back on anything else (with a toast);
/// here the value is read as it is and anything else reads as `fallback`.
pub(crate) fn parse_color(value: &str, fallback: [u8; 3]) -> [u8; 3] {
    let value = value.trim();
    let parts: Vec<&str> = value.split(',').map(str::trim).collect();
    if parts.len() == 3
        && parts
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
    {
        // `rgb(...)` with a channel over 255 draws 255.
        let channel = |part: &str| part.parse::<u16>().map_or(0, |n| n.min(255) as u8);
        return [channel(parts[0]), channel(parts[1]), channel(parts[2])];
    }
    let hex = value.strip_prefix('#').unwrap_or(value);
    if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let channel = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or(0);
        return [channel(0), channel(2), channel(4)];
    }
    fallback
}

/// One frame of the analyser: `getByteTimeDomainData` and `getByteFrequencyData` into arrays of [`BINS`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Frame {
    pub time: Vec<u8>,
    pub frequency: Vec<u8>,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            time: vec![128; BINS],
            frequency: vec![0; BINS],
        }
    }
}

/// The gain applied to samples entering the analyser: `0` when muted or invalid, otherwise `volume` clamped to `0..=1`,
/// matching how `createMediaElementSource(audio)` delivers post-volume, post-mute samples in Web Audio.
pub(crate) fn playback_gain(volume: f32, muted: bool) -> f32 {
    if muted || !volume.is_finite() {
        0.
    } else {
        volume.clamp(0., 1.)
    }
}

/// An `AnalyserNode` over a clip's samples, with its smoothing state (one per player, as the original makes one
/// analyser per player).
pub(crate) struct Analyser {
    fft: Arc<dyn realfft::RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    output: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    smoothed: Vec<f32>,
}

impl Analyser {
    pub(crate) fn new() -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(FFT_SIZE);
        // The specification's Blackman window: a0 0.42, a1 0.5, a2 0.08.
        let window = (0..FFT_SIZE)
            .map(|n| {
                let x = std::f32::consts::TAU * n as f32 / FFT_SIZE as f32;
                0.42 - 0.5 * x.cos() + 0.08 * (2. * x).cos()
            })
            .collect();
        Self {
            input: fft.make_input_vec(),
            output: fft.make_output_vec(),
            scratch: fft.make_scratch_vec(),
            fft,
            window,
            smoothed: vec![0.; BINS],
        }
    }

    /// The analyser read at sample `at` of `samples` (what is being heard) scaled by `gain` (`0..=1`): the last
    /// [`FFT_SIZE`] samples before it, silence before the clip's start, into `frame`.
    pub(crate) fn read(&mut self, samples: &[f32], at: usize, gain: f32, frame: &mut Frame) {
        let gain = if gain.is_finite() {
            gain.clamp(0., 1.)
        } else {
            0.
        };
        let end = at.min(samples.len());
        let start = end.saturating_sub(FFT_SIZE);
        let lead = FFT_SIZE - (end - start);
        let sample = |index: usize| {
            if index < lead {
                0.
            } else {
                samples[start + index - lead] * gain
            }
        };
        // `getByteTimeDomainData` into a shorter array: its first `length` values of the newest `fftSize` samples.
        frame.time.resize(BINS, 128);
        for (index, byte) in frame.time.iter_mut().enumerate() {
            *byte = (128. * (1. + sample(index))).floor().clamp(0., 255.) as u8;
        }
        for (index, value) in self.input.iter_mut().enumerate() {
            *value = sample(index) * self.window[index];
        }
        if self
            .fft
            .process_with_scratch(&mut self.input, &mut self.output, &mut self.scratch)
            .is_err()
        {
            return;
        }
        frame.frequency.resize(BINS, 0);
        let scale = 255. / (MAX_DB - MIN_DB);
        for (bin, byte) in frame.frequency.iter_mut().enumerate() {
            let magnitude = self.output[bin].norm() / FFT_SIZE as f32;
            let smoothed = SMOOTHING * self.smoothed[bin] + (1. - SMOOTHING) * magnitude;
            // A value that decays below what an `f32` holds is the zero the node would read.
            self.smoothed[bin] = if smoothed.is_finite() { smoothed } else { 0. };
            let decibels = 20. * self.smoothed[bin].log10();
            *byte = if decibels.is_finite() {
                (scale * (decibels - MIN_DB)).floor().clamp(0., 255.) as u8
            } else {
                0
            };
        }
    }
}

/// `drawOscilloscope`: the line's points in a box of `width` by `height`, and its colour. The original sets the
/// stroke colour at every point but strokes the path once, so the whole line takes the last point's colour.
pub(crate) fn scope(
    time: &[u8],
    width: f32,
    height: f32,
    color: [u8; 3],
    solid: bool,
) -> (Vec<(f32, f32)>, [u8; 3]) {
    const AMP: f32 = 3.;
    let count = time.len().max(1);
    let slice = width / count as f32;
    let points = time
        .iter()
        .enumerate()
        .map(|(index, byte)| {
            let v = (f32::from(*byte) - 128.) / 128.;
            (index as f32 * slice, height / 2. - v * AMP * height / 2.)
        })
        .collect();
    let stroke = match time.last() {
        Some(last) if !solid => {
            let v = ((f32::from(*last) - 128.) / 128.).abs();
            let along = (count - 1) as f32 / count as f32 * 155.;
            let tone = |base: u8, by: f32| (f32::from(base) + v * by + along).min(255.) as u8;
            [
                tone(color[0], 100.),
                tone(color[1], 50.),
                tone(color[2], 150.),
            ]
        }
        _ => color,
    };
    (points, stroke)
}

/// One bar of `drawSpectrograph`: its left edge, width, top, height, and its colour at the top and the bottom (the
/// same colour when solid).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Bar {
    pub x: f32,
    pub width: f32,
    pub top: f32,
    pub height: f32,
    pub top_color: [u8; 3],
    pub bottom_color: [u8; 3],
}

/// `drawSpectrograph`: every bar is `width / bins` wide and the next starts half a pixel after it, so only the low
/// bins fit in the canvas; the bars past its right edge, which the canvas clips, are left out. Heights are relative
/// to the loudest bin; nothing is drawn while every bin is zero.
pub(crate) fn bars(
    frequency: &[u8],
    width: f32,
    height: f32,
    color: [u8; 3],
    solid: bool,
) -> Vec<Bar> {
    let max = frequency.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return Vec::new();
    }
    let count = frequency.len() as f32;
    let bar_width = width / count;
    let mut out = Vec::new();
    let mut x = 0.;
    for (index, value) in frequency.iter().enumerate() {
        if x >= width {
            break;
        }
        let bar_height = f32::from(*value) / f32::from(max) * height;
        let along = index as f32 / count * 155.;
        let top = color.map(|base| (f32::from(base) + along).min(255.) as u8);
        let (top_color, bottom_color) = if solid {
            (color, color)
        } else {
            (top, top.map(|channel| channel.saturating_sub(50)))
        };
        if bar_height > 0. {
            out.push(Bar {
                x,
                width: bar_width,
                top: height - bar_height,
                height: bar_height,
                top_color,
                bottom_color,
            });
        }
        x += bar_width + 0.5;
    }
    out
}

/// One device-pixel column of merged spectrograph bars: its column index from the canvas's left edge, vertical span
/// in logical pixels, averaged top/bottom colours, and horizontal pixel coverage (`0..=1`) used as alpha so sub-pixel
/// bars antialias like an HTML5 canvas instead of snapping or dropping in gpui's quad bounds snapping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ColumnBar {
    pub column: usize,
    pub top: f32,
    pub height: f32,
    pub top_color: [u8; 3],
    pub bottom_color: [u8; 3],
    pub coverage: f32,
}

/// Merges logical [`Bar`]s onto device-pixel columns at `scale` (device pixels per logical pixel) by horizontal
/// coverage. Empty columns are omitted.
pub(crate) fn bar_columns(bars: &[Bar], width: f32, height: f32, scale: f32) -> Vec<ColumnBar> {
    if bars.is_empty() || width <= 0. || height <= 0. || !scale.is_finite() || scale <= 0. {
        return Vec::new();
    }
    let cols = (width * scale).ceil().max(0.) as usize;
    if cols == 0 {
        return Vec::new();
    }
    #[derive(Clone, Copy, Default)]
    struct Accum {
        coverage: f32,
        height: f32,
        top_rgb: [f32; 3],
        bottom_rgb: [f32; 3],
    }
    let mut accum = vec![Accum::default(); cols];
    for bar in bars {
        if bar.width <= 0. || bar.height <= 0. {
            continue;
        }
        let left_dp = bar.x * scale;
        let right_dp = (bar.x + bar.width) * scale;
        if right_dp <= 0. || left_dp >= cols as f32 {
            continue;
        }
        let first = left_dp.floor().max(0.) as usize;
        let last = (right_dp.ceil().min(cols as f32) as usize).min(cols);
        for (col, slot) in accum.iter_mut().enumerate().take(last).skip(first) {
            let cov = (right_dp.min((col + 1) as f32) - left_dp.max(col as f32)).max(0.);
            if cov <= 0. {
                continue;
            }
            slot.coverage += cov;
            slot.height += bar.height * cov;
            for ch in 0..3 {
                slot.top_rgb[ch] += f32::from(bar.top_color[ch]) * cov;
                slot.bottom_rgb[ch] += f32::from(bar.bottom_color[ch]) * cov;
            }
        }
    }
    let mut out = Vec::new();
    for (column, slot) in accum.into_iter().enumerate() {
        if slot.coverage <= 0. {
            continue;
        }
        let merged_height = (slot.height / slot.coverage).clamp(0., height);
        let channel = |sum: f32| (sum / slot.coverage).round().clamp(0., 255.) as u8;
        out.push(ColumnBar {
            column,
            top: height - merged_height,
            height: merged_height,
            top_color: [
                channel(slot.top_rgb[0]),
                channel(slot.top_rgb[1]),
                channel(slot.top_rgb[2]),
            ],
            bottom_color: [
                channel(slot.bottom_rgb[0]),
                channel(slot.bottom_rgb[1]),
                channel(slot.bottom_rgb[2]),
            ],
            coverage: slot.coverage.clamp(0., 1.),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_read_as_rgb_or_hex_with_the_default_otherwise() {
        assert_eq!(parse_color("255, 255, 255", [0; 3]), [255, 255, 255]);
        assert_eq!(parse_color("33,150,243", [0; 3]), [33, 150, 243]);
        assert_eq!(parse_color("#2196F3", [0; 3]), [33, 150, 243]);
        assert_eq!(parse_color("2196f3", [0; 3]), [33, 150, 243]);
        assert_eq!(parse_color("999, 0, 0", [0; 3]), [255, 0, 0]);
        assert_eq!(parse_color("255, 255, 255x", [1, 2, 3]), [1, 2, 3]);
        assert_eq!(parse_color("red", [1, 2, 3]), [1, 2, 3]);
    }

    #[test]
    fn playback_gain_follows_volume_and_mute() {
        assert_eq!(playback_gain(0.5, false), 0.5);
        assert_eq!(playback_gain(0.5, true), 0.);
        assert_eq!(playback_gain(1.5, false), 1.);
        assert_eq!(playback_gain(-0.2, false), 0.);
        assert_eq!(playback_gain(f32::NAN, false), 0.);
    }

    #[test]
    fn the_analyser_reads_silence_as_the_node_does() {
        let mut analyser = Analyser::new();
        let mut frame = Frame::default();
        analyser.read(&[0.; 4800], 4800, 1., &mut frame);
        assert!(frame.time.iter().all(|byte| *byte == 128));
        assert!(frame.frequency.iter().all(|byte| *byte == 0));
        // Before the clip's start the window is silence too.
        analyser.read(&[0.5; 10], 0, 1., &mut frame);
        assert!(frame.time.iter().all(|byte| *byte == 128));
    }

    #[test]
    fn a_tone_lights_its_bin_and_the_wave_swings() {
        // A 1 kHz sine at 48 kHz: bin 1000 / (48000 / 2048) = 42.7.
        let samples: Vec<f32> = (0..48_000)
            // Quiet enough (about -48 dB in its bin) that the bin stays under the -30 dB top of the byte scale.
            .map(|n| 0.02 * (std::f32::consts::TAU * 1000. * n as f32 / 48_000.).sin())
            .collect();
        let mut analyser = Analyser::new();
        let mut frame = Frame::default();
        // Smoothing reaches the steady value after a few reads.
        for step in 0..30 {
            analyser.read(&samples, 10_000 + step * 800, 1., &mut frame);
        }
        let loudest = (0..BINS).max_by_key(|bin| frame.frequency[*bin]).unwrap();
        assert!((42..=43).contains(&loudest), "loudest bin {loudest}");
        assert!(frame.frequency[400] < frame.frequency[loudest] / 2);
        assert!(frame.frequency[loudest] < 255);
        // 0.02 of 128 swings the wave bytes about two and a half steps either way.
        assert!(frame.time.iter().any(|byte| *byte >= 130));
        assert!(frame.time.iter().any(|byte| *byte <= 125));
    }

    #[test]
    fn analyser_scales_time_and_frequency_by_player_gain_and_flattens_when_muted() {
        let samples: Vec<f32> = (0..48_000)
            .map(|n| 0.8 * (std::f32::consts::TAU * 1000. * n as f32 / 48_000.).sin())
            .collect();
        let mut loud = Analyser::new();
        let mut quiet = Analyser::new();
        let mut loud_frame = Frame::default();
        let mut quiet_frame = Frame::default();
        for step in 0..30 {
            let at = 10_000 + step * 800;
            loud.read(&samples, at, playback_gain(1.0, false), &mut loud_frame);
            quiet.read(&samples, at, playback_gain(0.15, false), &mut quiet_frame);
        }
        let peak_swing = |time: &[u8]| {
            time.iter()
                .map(|b| (i16::from(*b) - 128).abs())
                .max()
                .unwrap_or(0)
        };
        let loud_swing = peak_swing(&loud_frame.time);
        let quiet_swing = peak_swing(&quiet_frame.time);
        // 0.8 * 128 ~= 102 at unity; 0.8 * 0.15 * 128 ~= 15 at 0.15 gain.
        assert!(loud_swing >= 95, "loud swing {loud_swing}");
        assert!(
            (12..=18).contains(&quiet_swing),
            "quiet swing {quiet_swing}"
        );
        // At 0.15 gain (-16.5 dB), the side bins drop sharply compared to full-scale input.
        let loud_peak_bin = *loud_frame.frequency.iter().max().unwrap();
        let quiet_peak_bin = *quiet_frame.frequency.iter().max().unwrap();
        assert_eq!(loud_peak_bin, 255);
        assert!(
            quiet_peak_bin < loud_peak_bin,
            "quiet peak {quiet_peak_bin} should fall below saturated loud peak {loud_peak_bin}"
        );

        // Muting produces a flat center wave immediately and decays the spectrum to silence.
        let mut muted_frame = loud_frame.clone();
        loud.read(&samples, 35_000, playback_gain(1.0, true), &mut muted_frame);
        assert!(muted_frame.time.iter().all(|byte| *byte == 128));
        for step in 0..60 {
            loud.read(
                &samples,
                35_000 + step * 800,
                playback_gain(1.0, true),
                &mut muted_frame,
            );
        }
        assert!(muted_frame.frequency.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn bar_columns_cover_every_pixel_with_fractional_coverage_at_1x_and_preserve_area() {
        let frequency = vec![200u8; BINS];
        let raw = bars(&frequency, 432., 60., [33, 150, 243], false);
        let cols = bar_columns(&raw, 432., 60., 1.0);
        // Every one of the 432 device-pixel columns is covered with no dropped moire gaps.
        assert_eq!(cols.len(), 432);
        for (expected_col, col) in cols.iter().enumerate() {
            assert_eq!(col.column, expected_col);
            assert!(
                (0.42..=0.501).contains(&col.coverage),
                "col {expected_col} coverage {} out of sub-pixel range",
                col.coverage
            );
            assert!((col.height - 60.).abs() < 1e-3);
        }
        // Total coverage matches total logical bar area clipped to the 432 px canvas.
        let expected_area: f32 = raw
            .iter()
            .map(|b| (b.x + b.width).min(432.) - b.x.min(432.))
            .sum();
        let actual_area: f32 = cols.iter().map(|c| c.coverage).sum();
        assert!((actual_area - expected_area).abs() < 1e-2);
    }

    #[test]
    fn bar_columns_handle_hidpi_and_wide_bars_with_exact_edge_coverage() {
        // At 2x scale on 432 px, bar_width is 0.84375 dp and pitch is 1.84375 dp: no bar is dropped.
        let frequency = vec![180u8; BINS];
        let raw = bars(&frequency, 432., 60., [33, 150, 243], true);
        let cols = bar_columns(&raw, 432., 60., 2.0);
        let expected_area: f32 = raw
            .iter()
            .map(|b| ((b.x + b.width) * 2.).min(864.) - (b.x * 2.).min(864.))
            .sum();
        let actual_area: f32 = cols.iter().map(|c| c.coverage).sum();
        assert!((actual_area - expected_area).abs() < 1e-2);
        assert!(cols.iter().all(|c| c.coverage > 0. && c.coverage <= 1.));

        // A single wide bar spanning [1.25, 3.75] device pixels has fractional edges and a solid interior pixel.
        let single = [Bar {
            x: 1.25,
            width: 2.5,
            top: 20.,
            height: 40.,
            top_color: [10, 20, 30],
            bottom_color: [0, 10, 20],
        }];
        let merged = bar_columns(&single, 10., 60., 1.0);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].column, 1);
        assert!((merged[0].coverage - 0.75).abs() < 1e-5);
        assert_eq!(merged[1].column, 2);
        assert!((merged[1].coverage - 1.0).abs() < 1e-5);
        assert_eq!(merged[2].column, 3);
        assert!((merged[2].coverage - 0.75).abs() < 1e-5);
    }

    #[test]
    fn the_scope_spans_the_box_and_takes_the_last_points_colour() {
        let mut time = vec![128u8; BINS];
        time[BINS - 1] = 192;
        let (points, color) = scope(&time, 400., 100., [0, 0, 0], false);
        assert_eq!(points.len(), BINS);
        assert_eq!(points[0], (0., 50.));
        // v = 0.5 at the last point: 50 - 0.5 * 3 * 50.
        assert!((points[BINS - 1].1 - -25.).abs() < 1e-3);
        // 0.5 * 100 + 1023 / 1024 * 155 = 204.8.
        assert_eq!(color, [204, 179, 229]);
        assert_eq!(scope(&time, 400., 100., [9, 9, 9], true).1, [9, 9, 9]);
    }

    #[test]
    fn bars_stop_at_the_right_edge_and_scale_to_the_loudest() {
        let mut frequency = vec![0u8; BINS];
        frequency[0] = 200;
        frequency[1] = 100;
        frequency[BINS - 1] = 255;
        let drawn = bars(&frequency, 432., 60., [33, 150, 243], false);
        // The far bin is past the canvas; the loudest still sets the scale.
        assert_eq!(drawn.len(), 2);
        assert!((drawn[0].height - 200. / 255. * 60.).abs() < 1e-3);
        assert!((drawn[1].x - (432. / 1024. + 0.5)).abs() < 1e-4);
        assert_eq!(drawn[0].top_color, [33, 150, 243]);
        assert_eq!(drawn[0].bottom_color, [0, 100, 193]);
        assert!(bars(&[0; BINS], 432., 60., [0; 3], false).is_empty());
    }
}
