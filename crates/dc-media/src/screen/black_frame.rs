//! Detects Windows Graphics Capture window shares that deliver only black (or black plus a cursor-sized region)
//! pictures, and drives bounded, backed-off probing of the window fallback before switching.

use super::SourceId;
use super::duplication::Method;
use std::time::{Duration, Instant};

/// Maximum per-channel RGB value still treated as black. Absorbs 8-bit BGRA <-> studio NV12 roundtrip noise (`0..=2`)
/// while treating dark non-black surfaces (such as `(8, 8, 8)` or `#0c0c0c`) as real pictures.
pub(crate) const BLACK_CHANNEL_MAX: u8 = 4;

/// Maximum studio-range NV12 luma (`Y = 16` for pure black) still treated as black in the sparse NV12 fallback sampler.
pub(crate) const BLACK_NV12_Y_MAX: u8 = 20;

/// Maximum studio-range NV12 chroma deviation from neutral (`128`) still treated as black.
pub(crate) const BLACK_NV12_UV_DEV_MAX: u8 = 5;

/// Maximum span (in source pixels) of a single cursor region on a black picture, covering high-DPI and custom game
/// cursors plus downscale filter bleed.
pub(crate) const MAX_CURSOR_PX: u32 = 128;

/// Downscaled BGRA sample dimensions for zero-copy GPU frames (`64x36` = 9 KiB).
pub(crate) const GPU_SAMPLE_WIDTH: u32 = 64;
pub(crate) const GPU_SAMPLE_HEIGHT: u32 = 36;

/// How often WGC frames are sampled while looking for the first real picture.
pub(crate) const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// Continuous visible, unheld black duration before the first fallback probe runs.
pub(crate) const DETECT_DURATION: Duration = Duration::from_secs(5);

/// Cap on single-tick delta so system sleep or standby cannot immediately expire [`DETECT_DURATION`].
pub(crate) const MAX_TICK_STEP: Duration = Duration::from_millis(250);

/// Maximum number of fallback probes attempted for a genuinely black window before backing off permanently.
pub(crate) const MAX_PROBES: u32 = 3;

/// Reason string passed to `Capture::replace_with_fallback`.
pub(crate) const FALLBACK_REASON: &str = "wgc_black_frames";

/// Classification of one sampled picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameClass {
    /// Every sampled pixel is within [`BLACK_CHANNEL_MAX`] of black.
    Black,
    /// Non-black pixels exist, all confined to a single cursor-sized bounding box and area budget.
    BlackWithCursor,
    /// Non-black content exceeds cursor bounds (a real picture).
    Real,
}

impl FrameClass {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::BlackWithCursor => "black_with_cursor",
            Self::Real => "real",
        }
    }
}

/// Outcome of a one-shot window fallback probe (`PrintWindow` -> `BitBlt`) run while WGC keeps streaming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProbeOutcome {
    /// Fallback capture produced a real non-black picture via this sub-method (`"gdi_printwindow"` or `"gdi_bitblt"`).
    NonBlack(&'static str),
    /// Fallback capture succeeded in reading the window and it is also black.
    StillBlack,
    /// Fallback capture could not read the window (hidden, occluded, display affinity, timeout, or disabled).
    Unavailable,
}

impl ProbeOutcome {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NonBlack(sub) => sub,
            Self::StillBlack => "still_black",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Action requested by [`BlackFrameWatch::tick`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WatchAction {
    None,
    /// Launch a non-blocking fallback probe (`attempt` is 1-based, up to [`MAX_PROBES`]).
    Probe {
        attempt: u32,
        black_ms: u64,
        samples: u32,
        last_class: FrameClass,
    },
}

/// Decision returned by [`BlackFrameWatch::finish_probe`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProbeDecision {
    /// Switch the active capture to the window fallback chain.
    Switch {
        attempt: u32,
        sub_method: &'static str,
    },
    /// Stay on WGC without interruption; future probes back off up to [`MAX_PROBES`].
    StayWgc {
        attempt: u32,
        remaining_probes: u32,
    },
    /// Ignore a stale probe result (already disarmed or a real picture arrived while the probe was in flight).
    Ignore,
}

/// Tracks the bounding box and count of non-black cells in a grid of `(grid_w, grid_h)` samples representing a
/// `(src_w, src_h)` picture, stopping early once the non-black region exceeds cursor bounds.
pub(crate) struct CursorBoxTracker {
    max_box_w: u32,
    max_box_h: u32,
    max_non_black: u64,
    non_black: u64,
    min_x: u32,
    max_x: u32,
    min_y: u32,
    max_y: u32,
}

impl CursorBoxTracker {
    pub(crate) fn new(grid_w: u32, grid_h: u32, src_w: u32, src_h: u32) -> Self {
        let cell_w = src_w.div_ceil(grid_w.max(1)).max(1);
        let cell_h = src_h.div_ceil(grid_h.max(1)).max(1);
        let downscaled = grid_w < src_w || grid_h < src_h;
        let pad = u32::from(downscaled);
        // Cap to 1/4 of each dimension so small windows do not treat a large portion of the frame as a cursor.
        let max_box_w = (MAX_CURSOR_PX.div_ceil(cell_w) + pad).min((grid_w / 4).max(1));
        let max_box_h = (MAX_CURSOR_PX.div_ceil(cell_h) + pad).min((grid_h / 4).max(1));
        let total_cells = u64::from(grid_w) * u64::from(grid_h);
        let max_non_black = (total_cells * 4 / 100).max(1);
        Self {
            max_box_w,
            max_box_h,
            max_non_black,
            non_black: 0,
            min_x: u32::MAX,
            max_x: 0,
            min_y: u32::MAX,
            max_y: 0,
        }
    }

    /// Records one non-black cell at `(x, y)`. Returns `true` when the non-black region now exceeds cursor bounds.
    #[inline]
    pub(crate) fn mark_non_black(&mut self, x: u32, y: u32) -> bool {
        self.non_black += 1;
        if x < self.min_x {
            self.min_x = x;
        }
        if x > self.max_x {
            self.max_x = x;
        }
        if y < self.min_y {
            self.min_y = y;
        }
        if y > self.max_y {
            self.max_y = y;
        }
        self.non_black > self.max_non_black
            || (self.max_x - self.min_x + 1) > self.max_box_w
            || (self.max_y - self.min_y + 1) > self.max_box_h
    }

    pub(crate) fn finish(self) -> FrameClass {
        if self.non_black == 0 {
            FrameClass::Black
        } else {
            FrameClass::BlackWithCursor
        }
    }
}

/// Classifies a tightly packed BGRA frame `(width, height)`.
pub(crate) fn classify_bgra(bgra: &[u8], width: u32, height: u32) -> FrameClass {
    classify_bgra_strided(bgra, width as usize * 4, width, height, width, height)
}

/// Classifies a strided BGRA sample grid `(grid_w, grid_h)` representing a source window of size `(src_w, src_h)`.
///
/// Returns [`FrameClass::Real`] immediately when non-black pixels exceed cursor bounds or when dimensions/slices are
/// invalid (failing closed so degenerate inputs never trigger fallback).
pub(crate) fn classify_bgra_strided(
    bgra: &[u8],
    stride: usize,
    grid_w: u32,
    grid_h: u32,
    src_w: u32,
    src_h: u32,
) -> FrameClass {
    if grid_w == 0 || grid_h == 0 || src_w == 0 || src_h == 0 {
        return FrameClass::Real;
    }
    let Some(row_bytes) = (grid_w as usize).checked_mul(4) else {
        return FrameClass::Real;
    };
    if stride < row_bytes {
        return FrameClass::Real;
    }
    let Some(min_len) = (grid_h as usize - 1)
        .checked_mul(stride)
        .and_then(|off| off.checked_add(row_bytes))
    else {
        return FrameClass::Real;
    };
    if bgra.len() < min_len {
        return FrameClass::Real;
    }
    let mut tracker = CursorBoxTracker::new(grid_w, grid_h, src_w, src_h);
    for y in 0..grid_h {
        let row = &bgra[y as usize * stride..y as usize * stride + row_bytes];
        for (x, px) in row.chunks_exact(4).enumerate() {
            if (px[0] > BLACK_CHANNEL_MAX
                || px[1] > BLACK_CHANNEL_MAX
                || px[2] > BLACK_CHANNEL_MAX)
                && tracker.mark_non_black(x as u32, y)
            {
                return FrameClass::Real;
            }
        }
    }
    tracker.finish()
}

/// Classifies a studio-range NV12 sparse grid packed as `2x2` blocks into a `(grid_w * 2) x (grid_h * 2)` NV12
/// staging buffer with row pitch `stride`, representing a source window of size `(src_w, src_h)`.
pub(crate) fn classify_nv12_blocks(
    nv12: &[u8],
    stride: usize,
    grid_w: u32,
    grid_h: u32,
    src_w: u32,
    src_h: u32,
) -> FrameClass {
    if grid_w == 0 || grid_h == 0 || src_w == 0 || src_h == 0 {
        return FrameClass::Real;
    }
    let tex_w = grid_w as usize * 2;
    let tex_h = grid_h as usize * 2;
    if stride < tex_w {
        return FrameClass::Real;
    }
    let uv_base = tex_h * stride;
    let min_len = uv_base + (grid_h as usize - 1) * stride + tex_w;
    if nv12.len() < min_len {
        return FrameClass::Real;
    }
    let mut tracker = CursorBoxTracker::new(grid_w, grid_h, src_w, src_h);
    for gy in 0..grid_h {
        let y_row0 = (gy as usize * 2) * stride;
        let y_row1 = y_row0 + stride;
        let uv_row = uv_base + gy as usize * stride;
        for gx in 0..grid_w {
            let x2 = gx as usize * 2;
            let y_max = nv12[y_row0 + x2]
                .max(nv12[y_row0 + x2 + 1])
                .max(nv12[y_row1 + x2])
                .max(nv12[y_row1 + x2 + 1]);
            let u = nv12[uv_row + x2];
            let v = nv12[uv_row + x2 + 1];
            let non_black = y_max > BLACK_NV12_Y_MAX
                || u.abs_diff(128) > BLACK_NV12_UV_DEV_MAX
                || v.abs_diff(128) > BLACK_NV12_UV_DEV_MAX;
            if non_black && tracker.mark_non_black(gx, gy) {
                return FrameClass::Real;
            }
        }
    }
    tracker.finish()
}

/// Tracks whether a Windows Graphics Capture window share has delivered only black (or black + cursor) frames since
/// starting, pacing low-cost sampling, sleep-safe continuous-black timing, and backed-off fallback probes.
#[derive(Debug)]
pub(crate) struct BlackFrameWatch {
    active: bool,
    last_sample_at: Option<Instant>,
    saw_black_sample: bool,
    black_samples: u32,
    last_class: FrameClass,
    elapsed: Duration,
    last_tick: Option<Instant>,
    probes_attempted: u32,
    probe_in_flight: bool,
}

impl BlackFrameWatch {
    pub(crate) fn new(source: SourceId, method: Method) -> Self {
        let active = matches!(source, SourceId::Window(_)) && method == Method::GraphicsCapture;
        Self {
            active,
            last_sample_at: None,
            saw_black_sample: false,
            black_samples: 0,
            last_class: FrameClass::Black,
            elapsed: Duration::ZERO,
            last_tick: None,
            probes_attempted: 0,
            probe_in_flight: false,
        }
    }

    /// Whether black-frame monitoring is still active. Once a real picture is seen, probes exhaust, or capture leaves
    /// WGC, this stays `false` and the check costs nothing.
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    /// Permanently disables black-frame monitoring for this capture session.
    pub(crate) fn disarm(&mut self) {
        self.active = false;
        self.probe_in_flight = false;
    }

    /// Whether a new frame should be sampled at `now` (immediately for the first frame, then at most once per
    /// [`SAMPLE_INTERVAL`]).
    pub(crate) fn should_sample(&self, now: Instant) -> bool {
        self.active
            && !self.probe_in_flight
            && self
                .last_sample_at
                .is_none_or(|at| now.saturating_duration_since(at) >= SAMPLE_INTERVAL)
    }

    /// Records that a frame sample was started at `now`.
    pub(crate) fn mark_sample_started(&mut self, now: Instant) {
        if self.active {
            self.last_sample_at = Some(now);
        }
    }

    /// Feeds one sampled frame classification into the watch. A [`FrameClass::Real`] picture permanently disarms it.
    pub(crate) fn record_sample(&mut self, class: FrameClass, now: Instant) {
        if !self.active {
            return;
        }
        if class == FrameClass::Real {
            self.disarm();
            return;
        }
        self.saw_black_sample = true;
        self.black_samples = self.black_samples.saturating_add(1);
        self.last_class = class;
        if self.last_tick.is_none() {
            self.last_tick = Some(now);
        }
    }

    fn required_wait(&self) -> Duration {
        DETECT_DURATION.saturating_mul(1u32 << self.probes_attempted.min(4))
    }

    /// Advances continuous visible, unheld black time and decides whether to launch a fallback probe.
    pub(crate) fn tick(
        &mut self,
        now: Instant,
        alive: bool,
        hidden: bool,
        held: bool,
    ) -> WatchAction {
        if !self.active || self.probe_in_flight || self.probes_attempted >= MAX_PROBES {
            return WatchAction::None;
        }
        if !alive || hidden || held {
            self.elapsed = Duration::ZERO;
            self.last_tick = None;
            return WatchAction::None;
        }
        if !self.saw_black_sample {
            return WatchAction::None;
        }
        if let Some(prev) = self.last_tick {
            let step = now.saturating_duration_since(prev).min(MAX_TICK_STEP);
            self.elapsed = self.elapsed.saturating_add(step);
        }
        self.last_tick = Some(now);
        if self.elapsed >= self.required_wait() {
            self.probes_attempted += 1;
            self.probe_in_flight = true;
            let black_ms = self.elapsed.as_millis() as u64;
            self.elapsed = Duration::ZERO;
            self.last_tick = None;
            return WatchAction::Probe {
                attempt: self.probes_attempted,
                black_ms,
                samples: self.black_samples,
                last_class: self.last_class,
            };
        }
        WatchAction::None
    }

    /// Applies the completed probe outcome, deciding whether to switch to fallback or stay on WGC.
    pub(crate) fn finish_probe(
        &mut self,
        outcome: ProbeOutcome,
        alive: bool,
        hidden: bool,
        held: bool,
    ) -> ProbeDecision {
        if !self.active || !self.probe_in_flight {
            self.probe_in_flight = false;
            return ProbeDecision::Ignore;
        }
        self.probe_in_flight = false;
        let attempt = self.probes_attempted;
        match outcome {
            ProbeOutcome::NonBlack(sub_method) if alive && !hidden && !held => {
                self.disarm();
                ProbeDecision::Switch {
                    attempt,
                    sub_method,
                }
            }
            ProbeOutcome::NonBlack(_) | ProbeOutcome::StillBlack | ProbeOutcome::Unavailable => {
                self.elapsed = Duration::ZERO;
                self.last_tick = None;
                let remaining_probes = MAX_PROBES.saturating_sub(attempt);
                if remaining_probes == 0 {
                    self.disarm();
                }
                ProbeDecision::StayWgc {
                    attempt,
                    remaining_probes,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_bgra(w: u32, h: u32, b: u8, g: u8, r: u8, a: u8) -> Vec<u8> {
        let mut out = vec![0u8; (w * h * 4) as usize];
        for px in out.chunks_exact_mut(4) {
            px.copy_from_slice(&[b, g, r, a]);
        }
        out
    }

    fn paint_rect(bgra: &mut [u8], w: u32, rect: (u32, u32, u32, u32), pixel: [u8; 4]) {
        let (rx, ry, rw, rh) = rect;
        for y in ry..ry + rh {
            for x in rx..rx + rw {
                let off = (y * w + x) as usize * 4;
                bgra[off..off + 4].copy_from_slice(&pixel);
            }
        }
    }

    fn advance_watch(
        watch: &mut BlackFrameWatch,
        start: Instant,
        from_ms: u64,
        to_ms: u64,
        step_ms: u64,
    ) -> WatchAction {
        let mut t = from_ms;
        loop {
            let action = watch.tick(start + Duration::from_millis(t), true, false, false);
            if action != WatchAction::None || t >= to_ms {
                return action;
            }
            t = (t + step_ms).min(to_ms);
        }
    }

    #[test]
    fn detector_distinguishes_real_black_cursor_on_black_dark_and_real_pictures() {
        // Pure opaque black and near-black NV12 roundtrip noise (<= 4).
        let pure_black = solid_bgra(1280, 720, 0, 0, 0, 255);
        assert_eq!(classify_bgra(&pure_black, 1280, 720), FrameClass::Black);
        let nv12_noise = solid_bgra(64, 36, 2, 1, 2, 255);
        assert_eq!(
            classify_bgra_strided(&nv12_noise, 64 * 4, 64, 36, 1920, 1080),
            FrameClass::Black
        );

        // Cursor on black (full-res 1280x720 and downscaled 64x36 representing 1920x1080).
        let mut with_cursor = solid_bgra(1280, 720, 0, 0, 0, 255);
        paint_rect(&mut with_cursor, 1280, (500, 300, 48, 48), [255, 255, 255, 255]);
        assert_eq!(
            classify_bgra(&with_cursor, 1280, 720),
            FrameClass::BlackWithCursor
        );
        let mut downscaled_cursor = solid_bgra(64, 36, 0, 0, 0, 255);
        paint_rect(&mut downscaled_cursor, 64, (20, 12, 3, 3), [200, 200, 200, 255]);
        assert_eq!(
            classify_bgra_strided(&downscaled_cursor, 64 * 4, 64, 36, 1920, 1080),
            FrameClass::BlackWithCursor
        );

        // Dark but NOT black (e.g. dark theme or dark game menu `(8, 8, 8)` or `(0, 0, 10)`).
        let dark_gray = solid_bgra(64, 36, 8, 8, 8, 255);
        assert_eq!(
            classify_bgra_strided(&dark_gray, 64 * 4, 64, 36, 1920, 1080),
            FrameClass::Real
        );
        let dark_blue = solid_bgra(320, 240, 10, 0, 0, 255);
        assert_eq!(classify_bgra(&dark_blue, 320, 240), FrameClass::Real);

        // Two small bright regions far apart (e.g. HUD elements) exceed cursor bounding box -> Real.
        let mut two_dots = solid_bgra(1280, 720, 0, 0, 0, 255);
        paint_rect(&mut two_dots, 1280, (20, 20, 16, 16), [255, 255, 255, 255]);
        paint_rect(&mut two_dots, 1280, (600, 400, 16, 16), [255, 255, 255, 255]);
        assert_eq!(classify_bgra(&two_dots, 1280, 720), FrameClass::Real);

        // Thin horizontal bar across a black screen -> Real.
        let mut bar = solid_bgra(64, 36, 0, 0, 0, 255);
        paint_rect(&mut bar, 64, (0, 35, 64, 1), [80, 80, 80, 255]);
        assert_eq!(
            classify_bgra_strided(&bar, 64 * 4, 64, 36, 1920, 1080),
            FrameClass::Real
        );
    }

    #[test]
    fn sparse_nv12_detector_classifies_black_cursor_and_dark_frames() {
        let (gw, gh) = (16u32, 16u32);
        let stride = (gw * 2) as usize;
        let y_len = (gh * 2) as usize * stride;
        let uv_len = gh as usize * stride;

        // Studio black: Y = 16, UV = 128.
        let mut nv12 = vec![16u8; y_len + uv_len];
        nv12[y_len..].fill(128);
        assert_eq!(
            classify_nv12_blocks(&nv12, stride, gw, gh, 1920, 1080),
            FrameClass::Black
        );

        // Single cursor block bright in Y.
        let mut with_cursor = nv12.clone();
        with_cursor[4 * 2 * stride + 5 * 2] = 220;
        assert_eq!(
            classify_nv12_blocks(&with_cursor, stride, gw, gh, 1920, 1080),
            FrameClass::BlackWithCursor
        );

        // Dark non-black gray (Y = 24 everywhere).
        let mut dark = nv12.clone();
        dark[..y_len].fill(24);
        assert_eq!(
            classify_nv12_blocks(&dark, stride, gw, gh, 1920, 1080),
            FrameClass::Real
        );

        // Dark saturated blue (Y = 17, U = 136 everywhere).
        let mut dark_blue = nv12;
        dark_blue[..y_len].fill(17);
        for chunk in dark_blue[y_len..].chunks_exact_mut(2) {
            chunk[0] = 136;
            chunk[1] = 128;
        }
        assert_eq!(
            classify_nv12_blocks(&dark_blue, stride, gw, gh, 1920, 1080),
            FrameClass::Real
        );
    }

    #[test]
    fn first_real_picture_permanently_ends_the_check() {
        let start = Instant::now();
        let mut watch = BlackFrameWatch::new(SourceId::Window(1), Method::GraphicsCapture);
        assert!(watch.is_active());
        assert!(watch.should_sample(start));

        // First frame is black + cursor: still active, samples throttled to 1 Hz.
        watch.mark_sample_started(start);
        watch.record_sample(FrameClass::BlackWithCursor, start);
        assert!(watch.is_active());
        assert!(!watch.should_sample(start + Duration::from_millis(500)));
        assert!(watch.should_sample(start + SAMPLE_INTERVAL));

        // Second sample is a real picture: permanently disarms.
        let t1 = start + SAMPLE_INTERVAL;
        watch.mark_sample_started(t1);
        watch.record_sample(FrameClass::Real, t1);
        assert!(!watch.is_active());
        assert!(!watch.should_sample(t1 + Duration::from_secs(60)));
        assert_eq!(
            advance_watch(&mut watch, start, 1_000, 30_000, 100),
            WatchAction::None
        );

        // Displays and non-WGC methods start disarmed.
        assert!(!BlackFrameWatch::new(SourceId::Display(1), Method::GraphicsCapture).is_active());
        assert!(!BlackFrameWatch::new(SourceId::Window(1), Method::WindowFallback).is_active());
    }

    #[test]
    fn decision_switches_on_non_black_probe_and_stays_with_backoff_and_cap_on_black() {
        let start = Instant::now();

        // Fallback non-black -> switch.
        let mut switch_watch = BlackFrameWatch::new(SourceId::Window(1), Method::GraphicsCapture);
        switch_watch.record_sample(FrameClass::BlackWithCursor, start);
        assert_eq!(
            advance_watch(&mut switch_watch, start, 0, 4_900, 100),
            WatchAction::None
        );
        assert_eq!(
            advance_watch(&mut switch_watch, start, 4_900, 5_100, 100),
            WatchAction::Probe {
                attempt: 1,
                black_ms: 5_000,
                samples: 1,
                last_class: FrameClass::BlackWithCursor,
            }
        );
        assert_eq!(
            switch_watch.finish_probe(ProbeOutcome::NonBlack("gdi_printwindow"), true, false, false),
            ProbeDecision::Switch {
                attempt: 1,
                sub_method: "gdi_printwindow",
            }
        );
        assert!(!switch_watch.is_active());

        // Fallback black -> stay on WGC, back off 5 s -> 10 s -> 20 s, then stop at MAX_PROBES.
        let mut black_watch = BlackFrameWatch::new(SourceId::Window(2), Method::GraphicsCapture);
        black_watch.record_sample(FrameClass::Black, start);

        // Attempt 1 at 5 s.
        assert!(matches!(
            advance_watch(&mut black_watch, start, 0, 5_100, 100),
            WatchAction::Probe { attempt: 1, .. }
        ));
        assert_eq!(
            black_watch.finish_probe(ProbeOutcome::StillBlack, true, false, false),
            ProbeDecision::StayWgc {
                attempt: 1,
                remaining_probes: 2,
            }
        );
        assert!(black_watch.is_active());

        // Attempt 2 requires 10 s more (not triggered at +9.9 s).
        assert_eq!(
            advance_watch(&mut black_watch, start, 5_100, 15_000, 100),
            WatchAction::None
        );
        assert!(matches!(
            advance_watch(&mut black_watch, start, 15_000, 15_200, 100),
            WatchAction::Probe { attempt: 2, .. }
        ));
        assert_eq!(
            black_watch.finish_probe(ProbeOutcome::Unavailable, true, false, false),
            ProbeDecision::StayWgc {
                attempt: 2,
                remaining_probes: 1,
            }
        );

        // Attempt 3 requires 20 s more, after which probing disarms permanently.
        assert_eq!(
            advance_watch(&mut black_watch, start, 15_200, 35_100, 100),
            WatchAction::None
        );
        assert!(matches!(
            advance_watch(&mut black_watch, start, 35_100, 35_300, 100),
            WatchAction::Probe { attempt: 3, .. }
        ));
        assert_eq!(
            black_watch.finish_probe(ProbeOutcome::StillBlack, true, false, false),
            ProbeDecision::StayWgc {
                attempt: 3,
                remaining_probes: 0,
            }
        );
        assert!(!black_watch.is_active());
        assert_eq!(
            advance_watch(&mut black_watch, start, 35_300, 100_000, 250),
            WatchAction::None
        );
    }

    #[test]
    fn hidden_held_closed_and_sleep_jumps_never_trigger_black_fallback() {
        let start = Instant::now();
        let mut watch = BlackFrameWatch::new(SourceId::Window(3), Method::GraphicsCapture);
        watch.record_sample(FrameClass::BlackWithCursor, start);

        // A single 60-second sleep jump adds at most MAX_TICK_STEP (250 ms), never firing immediately.
        assert_eq!(
            watch.tick(start + Duration::from_secs(60), true, false, false),
            WatchAction::None
        );

        // Accumulate 4 s, then minimize/hide -> resets continuous window.
        let base = start + Duration::from_secs(60);
        assert_eq!(
            advance_watch(&mut watch, base, 0, 4_000, 100),
            WatchAction::None
        );
        assert_eq!(
            watch.tick(base + Duration::from_millis(4_100), true, true, false),
            WatchAction::None
        );
        // After un-hiding, 2 s more is NOT enough (must wait full 5 s again).
        assert_eq!(
            advance_watch(&mut watch, base, 4_200, 6_200, 100),
            WatchAction::None
        );

        // Held resets too.
        assert_eq!(
            watch.tick(base + Duration::from_millis(6_300), true, false, true),
            WatchAction::None
        );
        assert_eq!(
            advance_watch(&mut watch, base, 6_400, 10_000, 100),
            WatchAction::None
        );

        // Probe completing after source became hidden/dead/held must NOT switch.
        let mut in_flight = BlackFrameWatch::new(SourceId::Window(4), Method::GraphicsCapture);
        in_flight.record_sample(FrameClass::Black, start);
        assert!(matches!(
            advance_watch(&mut in_flight, start, 0, 5_100, 100),
            WatchAction::Probe { attempt: 1, .. }
        ));
        assert_eq!(
            in_flight.finish_probe(ProbeOutcome::NonBlack("gdi_bitblt"), true, true, false),
            ProbeDecision::StayWgc {
                attempt: 1,
                remaining_probes: 2,
            }
        );

        // Real picture arriving while a probe is in flight makes finish_probe ignore the result.
        let mut arrived = BlackFrameWatch::new(SourceId::Window(5), Method::GraphicsCapture);
        arrived.record_sample(FrameClass::Black, start);
        assert!(matches!(
            advance_watch(&mut arrived, start, 0, 5_100, 100),
            WatchAction::Probe { attempt: 1, .. }
        ));
        arrived.record_sample(FrameClass::Real, start + Duration::from_millis(5_200));
        assert_eq!(
            arrived.finish_probe(ProbeOutcome::NonBlack("gdi_printwindow"), true, false, false),
            ProbeDecision::Ignore
        );
    }
}
