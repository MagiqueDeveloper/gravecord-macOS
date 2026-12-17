//! Real-time voice & game audio excitement detector for Nitro Auto Clipping.
//!
//! Tracks per-speaker 100 ms energy slots with 10 ms sub-frame continuity, a delayed rolling
//! median speaking baseline per speaker, and sliding-window detectors for shouting, rhythmic
//! laughter bursts, and multi-speaker group reactions. Triggers schedule an automatic clip save
//! after a 10-second post-trigger window (official module 325392 `calculateAutoclipRequest`),
//! with cooldown suppression and ±5 s smart RMS trim boundaries (`adjustTrimForRms`).

use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use tracing::debug;

/// Post-trigger delay before cutting the clip so the reaction after the hype moment is captured
/// (official module 325392 `process`: `now + 1e4`).
pub const POST_TRIGGER_DELAY_MS: u64 = 10_000;
/// Minimum time between two automatic clip saves.
pub const COOLDOWN_MS: u64 = 45_000;
/// Default auto-clip trimmed length around the peak moment (30 seconds, module 325392).
pub const DEFAULT_TRIM_MS: u64 = 30_000;
/// Maximum time a due trigger waits for a ready video buffer or save slot before expiring.
pub const MAX_DEFER_MS: u64 = 8_000;
/// Search radius around ideal trim boundaries to snap to the quietest second (module 325392 `adjustTrimForRms`).
const SMART_TRIM_RADIUS_MS: u64 = 5_000;
/// Maximum rolling RMS history kept for smart trimming (2.5 minutes at 1 Hz).
const RMS_HISTORY_CAP: usize = 150;
/// Maximum per-user meters tracked simultaneously.
const MAX_USER_METERS: usize = 64;

/// 100 ms slot duration and sample count at 48 kHz mono.
const SLOT_MS: u64 = 100;
const SLOT_SAMPLES: u64 = 4_800;
/// 10 ms sub-frame sample count at 48 kHz mono (10 sub-frames per 100 ms slot).
const SUBFRAME_SAMPLES: u32 = 480;
/// Minimum 10 ms sub-frames within a 100 ms slot carrying vocal energy (40 ms) to reject
/// impulsive clicks/keyboard transients (10-30 ms) while preserving syllables across boundaries.
const SUSTAINED_SUBFRAMES_MIN: u8 = 4;

/// Active speech RMS floor (~-38 dBFS) below which frames are treated as background/silence.
const SPEECH_FLOOR: f32 = 0.012;
/// Cold-start default speaking RMS (~-27 dBFS) before a speaker has enough baseline history.
const DEFAULT_BASELINE: f32 = 0.045;
/// Bounds for the adaptive per-speaker baseline RMS (covers quiet mics through AGC2-leveled speech).
const BASELINE_MIN: f32 = 0.018;
const BASELINE_MAX: f32 = 0.14;
/// Active 100 ms speech slots retained for each speaker's rolling median baseline (15 s of active speech).
const BASELINE_WINDOW: usize = 150;
/// Delay (in active 100 ms speech slots) before a slot enters the baseline median (2.5 s), so an
/// ongoing shout or laugh never inflates the speaker's own baseline while it is being judged.
const BASELINE_DELAY: usize = 25;
/// Minimum matured active speech slots required before speaker-relative detection activates
/// (1.0 s past the 2.5 s delay = ~3.5 s of normal talking, avoiding cold-start false triggers on AGC2).
const BASELINE_MIN_CALIBRATED: usize = 10;
/// Cold-start extreme scream floor (~-12.4 dBFS sustained >= 1.0 s) before a speaker is calibrated.
const COLD_START_SCREAM_RMS: f32 = 0.24;
/// Sliding slot history retained per speaker (3.0 s at 10 Hz).
const RECENT_SLOTS_CAP: usize = 32;

/// Shouting sliding window: 2.0 s (20 x 100 ms slots).
const SHOUT_WINDOW_SLOTS: u64 = 20;
/// Minimum sustained loud slots (1.0 s total) inside the 2.0 s window, allowing natural word/breath gaps.
const SHOUT_MIN_LOUD_SLOTS: u8 = 10;
/// Minimum slots reaching the stronger peak threshold (0.4 s) so mildly raised steady speech never fires.
const SHOUT_MIN_PEAK_SLOTS: u8 = 4;
/// Minimum first-to-last span (1.1 s) to reject any single loud word (~0.2-0.5 s).
const SHOUT_MIN_SPAN_SLOTS: u64 = 11;
/// Maximum silent/quiet internal gap (600 ms) tolerated inside a single shouting run.
const SHOUT_MAX_GAP_SLOTS: u64 = 6;
/// Extreme scream shortcut: >= 0.8 s sustained at >= 3.0x baseline (min 0.22 RMS).
const EXTREME_SHOUT_MIN_SLOTS: u8 = 8;

/// Laughter sliding window: 2.8 s (28 x 100 ms slots).
const LAUGH_WINDOW_SLOTS: u64 = 28;
/// Minimum distinct "ha" bursts within the 2.8 s window.
const LAUGH_MIN_BURSTS: u8 = 4;
/// Minimum span from first laugh burst to last laugh burst (1.2 s).
const LAUGH_MIN_SPAN_SLOTS: u64 = 12;
/// Maximum duration of one individual laugh pulse (600 ms); longer flat runs are speech/shouting.
const LAUGH_MAX_BURST_SLOTS: u64 = 6;

/// Multi-speaker group reaction sliding window: 2.0 s (20 x 100 ms slots).
const GROUP_WINDOW_SLOTS: u64 = 20;
/// Minimum elevated sustained slots per speaker (0.6 s) to count as excited in a group reaction.
const GROUP_MIN_SLOTS_PER_USER: u8 = 6;
/// Maximum slot separation (400 ms) between two speakers' elevated audio to count as overlapping.
const GROUP_OVERLAP_TOLERANCE_SLOTS: u64 = 4;

/// Minimum interval between repeated cooldown debug logs (avoid per-100ms spam).
const COOLDOWN_LOG_INTERVAL_MS: u64 = 5_000;

/// What kind of audio highlight triggered an auto clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalKind {
    Shouting,
    Laughter,
}

impl SignalKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shouting => "shouting",
            Self::Laughter => "laughter",
        }
    }

    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Shouting => "Shouting",
            Self::Laughter => "LOL",
        }
    }
}

/// A single detected audio event recorded on the clip timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct DetectedAudioEvent {
    pub kind: SignalKind,
    pub timestamp_ms: u64,
    pub user_id: Option<u64>,
    pub confidence: f32,
}

/// A ready-to-save auto-clip trigger returned once its post-trigger delay has elapsed.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoClipTrigger {
    pub kind: SignalKind,
    pub user_id: Option<u64>,
    pub trigger_ms: u64,
    pub due_ms: u64,
    pub trim_start_ms: u64,
    pub trim_end_ms: u64,
    pub confidence: f32,
    pub events: Vec<DetectedAudioEvent>,
}

impl AutoClipTrigger {
    /// Serializes detected events into official v6 `audioEvents` entries relative to `clip_start_ms`.
    pub fn audio_events_json(&self, clip_start_ms: u64, clip_length_ms: u64) -> Vec<Value> {
        let mut out = Vec::with_capacity(self.events.len().max(1));
        for event in &self.events {
            let rel_ms = event.timestamp_ms.saturating_sub(clip_start_ms);
            if clip_length_ms > 0 && rel_ms > clip_length_ms {
                continue;
            }
            out.push(serde_json::json!({
                "type": event.kind.as_str(),
                "timestamp": event.timestamp_ms,
                "offsetMs": rel_ms,
                "confidence": (event.confidence * 100.0).round() / 100.0,
                "userId": event.user_id.filter(|&id| id > 0).map(|id| id.to_string()),
            }));
        }
        if out.is_empty() {
            let rel_ms = self
                .trigger_ms
                .saturating_sub(clip_start_ms)
                .min(clip_length_ms);
            out.push(serde_json::json!({
                "type": self.kind.as_str(),
                "timestamp": self.trigger_ms,
                "offsetMs": rel_ms,
                "confidence": (self.confidence * 100.0).round() / 100.0,
                "userId": self.user_id.filter(|&id| id > 0).map(|id| id.to_string()),
            }));
        }
        out
    }

    /// Official v6 `decision` JSON object for this auto clip.
    pub fn decision_json(&self, clip_end_ms: u64) -> Value {
        serde_json::json!({
            "signal": {
                "type": self.kind.as_str(),
                "userId": self.user_id.filter(|&id| id > 0).map(|id| id.to_string()),
                "confidence": (self.confidence * 100.0).round() / 100.0,
            },
            "timestamp": clip_end_ms,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct SlotSummary {
    slot: u64,
    rms: f32,
    sustained: bool,
}

#[derive(Clone, Debug)]
struct UserMeter {
    /// Current 100 ms slot being accumulated.
    slot_id: u64,
    slot_sum_sq: f64,
    slot_samples: u64,
    /// Current 10 ms sub-frame accumulator inside the 100 ms slot.
    sub_sum_sq: f64,
    sub_samples: u32,
    sub_rms: [f32; 16],
    sub_count: u8,
    /// Rolling 100 ms slot history (up to 3.2 s).
    recent: VecDeque<SlotSummary>,
    /// Delayed queue holding the last 2.5 s of active speech before entering the baseline median.
    baseline_delay: VecDeque<f32>,
    /// Rolling window of active speech slot RMS values for the speaker-relative median.
    baseline_samples: VecDeque<f32>,
    /// Cached median of `baseline_samples`, clamped to `[BASELINE_MIN, BASELINE_MAX]`.
    baseline_rms: f32,
    /// Last 1-second bucket recorded into smart-trim RMS history.
    last_rms_sec: u64,
    sec_peak_rms: f32,
    last_seen_ms: u64,
}

impl UserMeter {
    fn new(now_ms: u64) -> Self {
        Self {
            slot_id: now_ms / SLOT_MS,
            slot_sum_sq: 0.0,
            slot_samples: 0,
            sub_sum_sq: 0.0,
            sub_samples: 0,
            sub_rms: [0.0; 16],
            sub_count: 0,
            recent: VecDeque::with_capacity(RECENT_SLOTS_CAP),
            baseline_delay: VecDeque::with_capacity(BASELINE_DELAY + 1),
            baseline_samples: VecDeque::with_capacity(BASELINE_WINDOW + 1),
            baseline_rms: DEFAULT_BASELINE,
            last_rms_sec: now_ms / 1_000,
            sec_peak_rms: 0.0,
            last_seen_ms: now_ms,
        }
    }

    /// Feeds mono 48 kHz samples and returns a completed 100 ms slot if the clock advanced past `slot_id`.
    fn push(&mut self, samples: &[f32], now_ms: u64) -> Option<SlotSummary> {
        self.last_seen_ms = now_ms;
        let slot = now_ms / SLOT_MS;
        let finished = if slot > self.slot_id && self.slot_samples > 0 {
            let summary = self.finish_slot();
            self.slot_id = slot;
            Some(summary)
        } else {
            if slot != self.slot_id {
                self.slot_id = slot;
            }
            None
        };

        for &s in samples {
            let v = if s.is_finite() { f64::from(s) } else { 0.0 };
            let sq = v * v;
            self.slot_sum_sq += sq;
            self.slot_samples += 1;
            self.sub_sum_sq += sq;
            self.sub_samples += 1;
            if self.sub_samples >= SUBFRAME_SAMPLES {
                self.record_subframe();
            }
        }
        finished
    }

    /// Flushes the open 100 ms slot if `now_ms` has moved past it (needed when voice pushes stop in silence).
    fn flush(&mut self, now_ms: u64) -> Option<SlotSummary> {
        let slot = now_ms / SLOT_MS;
        if slot > self.slot_id && self.slot_samples > 0 {
            let summary = self.finish_slot();
            self.slot_id = slot;
            Some(summary)
        } else {
            None
        }
    }

    fn record_subframe(&mut self) {
        if self.sub_samples == 0 {
            return;
        }
        let rms = (self.sub_sum_sq / f64::from(self.sub_samples)).sqrt() as f32;
        if (self.sub_count as usize) < self.sub_rms.len() {
            self.sub_rms[self.sub_count as usize] = rms;
            self.sub_count += 1;
        }
        self.sub_sum_sq = 0.0;
        self.sub_samples = 0;
    }

    fn finish_slot(&mut self) -> SlotSummary {
        if self.sub_samples >= SUBFRAME_SAMPLES / 2 {
            self.record_subframe();
        }
        // Normalize against a full 100 ms slot so sparse clicks/fragments do not look louder than they are.
        let denom = self.slot_samples.max(SLOT_SAMPLES) as f64;
        let rms = (self.slot_sum_sq / denom).sqrt() as f32;

        let sustained_floor = (rms * 0.55).max(SPEECH_FLOOR);
        let active_subs = self.sub_rms[..self.sub_count as usize]
            .iter()
            .filter(|&&r| r >= sustained_floor)
            .count() as u8;
        let sustained = rms >= SPEECH_FLOOR && active_subs >= SUSTAINED_SUBFRAMES_MIN;

        let summary = SlotSummary {
            slot: self.slot_id,
            rms,
            sustained,
        };

        self.recent.push_back(summary);
        while self.recent.len() > RECENT_SLOTS_CAP {
            self.recent.pop_front();
        }

        // Reset accumulators for the next slot.
        self.slot_sum_sq = 0.0;
        self.slot_samples = 0;
        self.sub_sum_sq = 0.0;
        self.sub_samples = 0;
        self.sub_count = 0;

        summary
    }

    /// Feeds a finished sustained speech slot into the 2.5 s delayed rolling-median baseline.
    fn update_baseline(&mut self, summary: SlotSummary) {
        if !summary.sustained {
            return;
        }
        self.baseline_delay.push_back(summary.rms);
        if self.baseline_delay.len() <= BASELINE_DELAY {
            return;
        }
        if let Some(matured) = self.baseline_delay.pop_front() {
            self.baseline_samples.push_back(matured);
            while self.baseline_samples.len() > BASELINE_WINDOW {
                self.baseline_samples.pop_front();
            }
            self.recompute_baseline();
        }
    }

    fn is_calibrated(&self) -> bool {
        self.baseline_samples.len() >= BASELINE_MIN_CALIBRATED
    }

    fn recompute_baseline(&mut self) {
        if self.baseline_samples.is_empty() {
            self.baseline_rms = DEFAULT_BASELINE;
            return;
        }
        let mut sorted: Vec<f32> = self.baseline_samples.iter().copied().collect();
        sorted.sort_by(f32::total_cmp);
        // 70th percentile tracks the speaker's voiced syllable level without being pulled down
        // by syllable-boundary dips, while still remaining insensitive to short shouts.
        let idx = ((sorted.len() - 1) * 7) / 10;
        self.baseline_rms = sorted[idx].clamp(BASELINE_MIN, BASELINE_MAX);
    }

    /// Evaluates shouting over the 2.0 s sliding window ending at `now_slot`.
    /// Returns `Some(confidence)` when a sustained shout or extreme scream is present.
    fn detect_shout(&self, now_slot: u64) -> Option<f32> {
        let min_slot = now_slot.saturating_sub(SHOUT_WINDOW_SLOTS - 1);
        if !self.is_calibrated() {
            // Before the speaker's own level is known, only fire on unmistakable sustained screaming.
            let mut count = 0u8;
            let mut first: Option<u64> = None;
            let mut last = 0u64;
            for s in self.recent.iter().filter(|s| s.slot >= min_slot && s.slot <= now_slot) {
                if s.sustained && s.rms >= COLD_START_SCREAM_RMS {
                    count = count.saturating_add(1);
                    if first.is_none() {
                        first = Some(s.slot);
                    }
                    last = s.slot;
                }
            }
            let span = first.map_or(0, |f| last.saturating_sub(f) + 1);
            return (count >= SHOUT_MIN_LOUD_SLOTS && span >= SHOUT_MIN_SPAN_SLOTS).then_some(0.90);
        }

        let shout_thresh = (self.baseline_rms * 1.85).max(0.080);
        let peak_thresh = (self.baseline_rms * 2.15).max(0.105);
        let extreme_thresh = (self.baseline_rms * 3.0).max(0.220);

        // Scan contiguous runs allowing internal gaps <= SHOUT_MAX_GAP_SLOTS (600 ms).
        let mut best_loud = 0u8;
        let mut best_peak = 0u8;
        let mut best_span = 0u64;
        let mut best_max_rms = 0.0f32;
        let mut extreme_count = 0u8;
        let mut extreme_first: Option<u64> = None;
        let mut extreme_last = 0u64;

        let mut run_first: Option<u64> = None;
        let mut run_last = 0u64;
        let mut run_loud = 0u8;
        let mut run_peak = 0u8;
        let mut run_max_rms = 0.0f32;

        for s in self.recent.iter().filter(|s| s.slot >= min_slot && s.slot <= now_slot) {
            if !s.sustained {
                continue;
            }
            if s.rms >= extreme_thresh {
                extreme_count = extreme_count.saturating_add(1);
                if extreme_first.is_none() {
                    extreme_first = Some(s.slot);
                }
                extreme_last = s.slot;
            }
            if s.rms >= shout_thresh {
                let starts_new = run_first.is_none()
                    || s.slot.saturating_sub(run_last) > SHOUT_MAX_GAP_SLOTS;
                if starts_new {
                    run_first = Some(s.slot);
                    run_loud = 0;
                    run_peak = 0;
                    run_max_rms = 0.0;
                }
                run_last = s.slot;
                run_loud = run_loud.saturating_add(1);
                if s.rms >= peak_thresh {
                    run_peak = run_peak.saturating_add(1);
                }
                run_max_rms = run_max_rms.max(s.rms);
                let span = run_last.saturating_sub(run_first.unwrap_or(run_last)) + 1;
                if run_loud > best_loud || (run_loud == best_loud && span > best_span) {
                    best_loud = run_loud;
                    best_peak = run_peak;
                    best_span = span;
                    best_max_rms = run_max_rms;
                }
            }
        }

        let normal_shout = best_loud >= SHOUT_MIN_LOUD_SLOTS
            && best_peak >= SHOUT_MIN_PEAK_SLOTS
            && best_span >= SHOUT_MIN_SPAN_SLOTS;
        let extreme_span = extreme_first.map_or(0, |f| extreme_last.saturating_sub(f) + 1);
        let extreme_shout =
            extreme_count >= EXTREME_SHOUT_MIN_SLOTS && extreme_span >= u64::from(EXTREME_SHOUT_MIN_SLOTS);

        if normal_shout || extreme_shout {
            let ratio = best_max_rms / self.baseline_rms.max(BASELINE_MIN);
            let confidence = ((ratio - 1.5) / 2.0).clamp(0.60, 1.0);
            Some(confidence)
        } else {
            None
        }
    }

    /// Evaluates rhythmic solo laughter over the 2.8 s sliding window ending at `now_slot`.
    /// Requires >= 4 distinct vocal bursts separated by clear modulation dips.
    fn detect_laughter(&self, now_slot: u64) -> Option<f32> {
        if !self.is_calibrated() {
            return None;
        }
        let min_slot = now_slot.saturating_sub(LAUGH_WINDOW_SLOTS - 1);
        let high_thresh = (self.baseline_rms * 1.55).max(0.060);
        let mean_peak_thresh = (self.baseline_rms * 1.75).max(0.070);

        let mut in_burst = false;
        let mut burst_start = 0u64;
        let mut burst_end = 0u64;
        let mut burst_peak = 0.0f32;

        let mut bursts = 0u8;
        let mut first_burst_start: Option<u64> = None;
        let mut last_burst_end = 0u64;
        let mut peak_sum = 0.0f32;

        for slot in min_slot..=now_slot {
            let entry = self.recent.iter().find(|s| s.slot == slot);
            let (rms, sustained) = entry.map_or((0.0, false), |s| (s.rms, s.sustained));

            if !in_burst {
                if sustained && rms >= high_thresh {
                    in_burst = true;
                    burst_start = slot;
                    burst_end = slot;
                    burst_peak = rms;
                }
            } else {
                let dip_thresh = (burst_peak * 0.55).max(0.025);
                if rms <= dip_thresh {
                    let len = burst_end.saturating_sub(burst_start) + 1;
                    if len <= LAUGH_MAX_BURST_SLOTS {
                        bursts = bursts.saturating_add(1);
                        if first_burst_start.is_none() {
                            first_burst_start = Some(burst_start);
                        }
                        last_burst_end = burst_end;
                        peak_sum += burst_peak;
                    }
                    in_burst = false;
                } else if sustained && rms >= high_thresh {
                    burst_end = slot;
                    burst_peak = burst_peak.max(rms);
                }
            }
        }
        // Count the trailing burst if we are still inside a valid short pulse at `now_slot`.
        if in_burst {
            let len = burst_end.saturating_sub(burst_start) + 1;
            if len <= LAUGH_MAX_BURST_SLOTS {
                bursts = bursts.saturating_add(1);
                if first_burst_start.is_none() {
                    first_burst_start = Some(burst_start);
                }
                last_burst_end = burst_end;
                peak_sum += burst_peak;
            }
        }

        let span = first_burst_start.map_or(0, |f| last_burst_end.saturating_sub(f) + 1);
        if bursts >= LAUGH_MIN_BURSTS && span >= LAUGH_MIN_SPAN_SLOTS {
            let mean_peak = peak_sum / f32::from(bursts);
            if mean_peak >= mean_peak_thresh {
                let ratio = mean_peak / self.baseline_rms.max(BASELINE_MIN);
                let confidence = ((ratio - 1.3) / 1.8).clamp(0.58, 0.96);
                return Some(confidence);
            }
        }
        None
    }

    /// Evaluates a shorter loud voice reaction boosted by a simultaneous game audio peak.
    fn detect_game_boosted_shout(&self, now_slot: u64) -> Option<f32> {
        if !self.is_calibrated() {
            return None;
        }
        let min_slot = now_slot.saturating_sub(SHOUT_WINDOW_SLOTS - 1);
        let thresh = (self.baseline_rms * 1.75).max(0.080);
        let peak_thresh = (self.baseline_rms * 2.0).max(0.100);
        let mut loud = 0u8;
        let mut peaks = 0u8;
        let mut first: Option<u64> = None;
        let mut last = 0u64;
        let mut max_rms = 0.0f32;
        for s in self.recent.iter().filter(|s| s.slot >= min_slot && s.slot <= now_slot) {
            if s.sustained && s.rms >= thresh {
                loud = loud.saturating_add(1);
                if s.rms >= peak_thresh {
                    peaks = peaks.saturating_add(1);
                }
                if first.is_none() {
                    first = Some(s.slot);
                }
                last = s.slot;
                max_rms = max_rms.max(s.rms);
            }
        }
        let span = first.map_or(0, |f| last.saturating_sub(f) + 1);
        if loud >= 6 && peaks >= 2 && span >= 6 {
            let ratio = max_rms / self.baseline_rms.max(BASELINE_MIN);
            Some(((ratio - 1.4) / 2.0).clamp(0.60, 0.95))
        } else {
            None
        }
    }

    /// Returns `(elevated_count, first_slot, last_slot, has_peak)` over the group reaction window.
    fn group_elevation(&self, now_slot: u64) -> Option<(u8, u64, u64)> {
        if !self.is_calibrated() {
            return None;
        }
        let min_slot = now_slot.saturating_sub(GROUP_WINDOW_SLOTS - 1);
        let thresh = (self.baseline_rms * 1.55).max(0.060);
        let peak_thresh = (self.baseline_rms * 1.75).max(0.070);
        let mut count = 0u8;
        let mut has_peak = false;
        let mut first: Option<u64> = None;
        let mut last = 0u64;
        for s in self.recent.iter().filter(|s| s.slot >= min_slot && s.slot <= now_slot) {
            if s.sustained && s.rms >= thresh {
                count = count.saturating_add(1);
                if s.rms >= peak_thresh {
                    has_peak = true;
                }
                if first.is_none() {
                    first = Some(s.slot);
                }
                last = s.slot;
            }
        }
        if count >= GROUP_MIN_SLOTS_PER_USER && has_peak {
            Some((count, first.unwrap_or(now_slot), last))
        } else {
            None
        }
    }
}

#[derive(Clone, Debug)]
struct PendingAutoClip {
    kind: SignalKind,
    user_id: Option<u64>,
    trigger_ms: u64,
    due_ms: u64,
    confidence: f32,
    events: Vec<DetectedAudioEvent>,
    logged_waiting_buffer: bool,
    logged_waiting_in_flight: bool,
}

/// Stateful real-time detector owned by [`crate::Recorder`].
#[derive(Default)]
pub struct AutoClipDetector {
    enabled: bool,
    users: BTreeMap<u64, UserMeter>,
    app_bucket_sec: u64,
    app_sum_sq: f64,
    app_samples: u64,
    app_baseline: f32,
    app_peak_sec: u64,
    rms_history: VecDeque<(u64, f32)>,
    pending: Option<PendingAutoClip>,
    last_saved_ms: u64,
    last_cooldown_log_ms: u64,
}

impl AutoClipDetector {
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            if !enabled {
                self.reset();
            }
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn reset(&mut self) {
        self.users.clear();
        self.app_bucket_sec = 0;
        self.app_sum_sq = 0.0;
        self.app_samples = 0;
        self.app_baseline = 0.03;
        self.app_peak_sec = 0;
        self.rms_history.clear();
        self.pending = None;
        self.last_cooldown_log_ms = 0;
    }

    /// Feeds stereo application/game audio to assist voice-reaction triggers and smart-trim RMS history.
    pub fn on_application_samples(&mut self, samples: &[f32], now_ms: u64) {
        if !self.enabled || samples.is_empty() {
            return;
        }
        let sec = now_ms / 1_000;
        if sec != self.app_bucket_sec && self.app_samples > 0 {
            let rms = (self.app_sum_sq / self.app_samples as f64).sqrt() as f32;
            let baseline = self.app_baseline.max(0.02);
            if rms >= (baseline * 2.5).max(0.14) {
                self.app_peak_sec = self.app_bucket_sec;
            }
            if rms > 0.005 {
                self.app_baseline = (baseline * 0.94 + rms * 0.06).clamp(0.02, 0.12);
            }
            self.record_rms(self.app_bucket_sec.saturating_mul(1_000) + 500, rms * 0.5);
            self.app_sum_sq = 0.0;
            self.app_samples = 0;
            self.app_bucket_sec = sec;
        } else if sec != self.app_bucket_sec {
            self.app_bucket_sec = sec;
        }
        // Stride by 2 to keep CPU cost negligible on stereo game audio.
        let mut energy = 0.0f64;
        let mut count = 0u64;
        for s in samples.iter().step_by(2) {
            let v = if s.is_finite() { f64::from(*s) } else { 0.0 };
            energy += v * v;
            count += 1;
        }
        self.app_sum_sq += energy;
        self.app_samples += count;
    }

    /// Feeds mono 48 kHz voice audio for `user_id` (`0` for legacy single voice track).
    pub fn on_voice_samples(&mut self, user_id: u64, samples: &[f32], now_ms: u64) {
        if !self.enabled || samples.is_empty() {
            return;
        }
        if self.users.len() >= MAX_USER_METERS && !self.users.contains_key(&user_id)
            && let Some(stale) = self
                .users
                .iter()
                .min_by_key(|(_, meter)| meter.last_seen_ms)
                .map(|(&id, _)| id)
        {
            self.users.remove(&stale);
        }
        let finished = self
            .users
            .entry(user_id)
            .or_insert_with(|| UserMeter::new(now_ms))
            .push(samples, now_ms);

        if let Some(summary) = finished {
            self.on_slot_finished(user_id, summary);
        }
    }

    /// Flushes any open 100 ms voice slot whose clock time has elapsed without further samples
    /// (voice gates stop pushing samples in silence, so polling must close trailing slots).
    pub fn flush(&mut self, now_ms: u64) {
        if !self.enabled {
            return;
        }
        let user_ids: Vec<u64> = self.users.keys().copied().collect();
        for user_id in user_ids {
            let finished = self
                .users
                .get_mut(&user_id)
                .and_then(|meter| meter.flush(now_ms));
            if let Some(summary) = finished {
                self.on_slot_finished(user_id, summary);
            }
        }
    }

    fn on_slot_finished(&mut self, user_id: u64, summary: SlotSummary) {
        let slot_ms = summary.slot.saturating_mul(SLOT_MS) + SLOT_MS / 2;
        let sec = summary.slot / 10;

        // Record 1 Hz peak RMS for smart trim boundaries.
        if let Some(meter) = self.users.get_mut(&user_id) {
            if sec != meter.last_rms_sec {
                let prev_sec = meter.last_rms_sec;
                let prev_peak = meter.sec_peak_rms;
                meter.last_rms_sec = sec;
                meter.sec_peak_rms = summary.rms;
                if prev_peak > 0.0 {
                    self.record_rms(prev_sec.saturating_mul(1_000) + 500, prev_peak);
                }
            } else {
                meter.sec_peak_rms = meter.sec_peak_rms.max(summary.rms);
            }
        }
        self.record_rms(sec.saturating_mul(1_000) + 500, summary.rms);

        let detected = {
            let Some(meter) = self.users.get(&user_id) else {
                return;
            };
            let shout = meter.detect_shout(summary.slot);
            let game_peak_near =
                self.app_peak_sec > 0 && self.app_peak_sec.abs_diff(sec) <= 2;
            let boosted_shout = if shout.is_none() && game_peak_near {
                meter.detect_game_boosted_shout(summary.slot)
            } else {
                None
            };
            let laugh = if shout.is_none() && boosted_shout.is_none() {
                meter.detect_laughter(summary.slot)
            } else {
                None
            };
            if let Some(confidence) = shout.or(boosted_shout) {
                Some((SignalKind::Shouting, confidence))
            } else if let Some(confidence) = laugh {
                Some((SignalKind::Laughter, confidence))
            } else if self.detect_group_reaction(summary.slot) {
                Some((SignalKind::Laughter, 0.88))
            } else {
                None
            }
        };

        if let Some(meter) = self.users.get_mut(&user_id) {
            meter.update_baseline(summary);
        }

        if let Some((kind, confidence)) = detected {
            let event = DetectedAudioEvent {
                kind,
                timestamp_ms: slot_ms,
                user_id: (user_id > 0).then_some(user_id),
                confidence,
            };
            self.on_detected(event, slot_ms);
        }
    }

    fn detect_group_reaction(&self, now_slot: u64) -> bool {
        let mut excited: Vec<(u64, u64)> = Vec::new();
        for meter in self.users.values() {
            if let Some((_, first, last)) = meter.group_elevation(now_slot) {
                excited.push((first, last));
            }
        }
        if excited.len() < 2 {
            return false;
        }
        for (i, &(a_start, a_end)) in excited.iter().enumerate() {
            for &(b_start, b_end) in &excited[i + 1..] {
                let overlaps = a_start <= b_end.saturating_add(GROUP_OVERLAP_TOLERANCE_SLOTS)
                    && b_start <= a_end.saturating_add(GROUP_OVERLAP_TOLERANCE_SLOTS);
                if overlaps {
                    return true;
                }
            }
        }
        false
    }

    fn on_detected(&mut self, event: DetectedAudioEvent, now_ms: u64) {
        if let Some(pending) = self.pending.as_mut() {
            if pending.events.len() < 8
                && pending
                    .events
                    .last()
                    .is_none_or(|prev| event.timestamp_ms.saturating_sub(prev.timestamp_ms) >= 1_500)
            {
                pending.events.push(event.clone());
            }
            if event.confidence > pending.confidence {
                pending.confidence = event.confidence;
                pending.kind = event.kind;
                pending.user_id = event.user_id;
            }
            return;
        }
        if self.last_saved_ms > 0 && now_ms.saturating_sub(self.last_saved_ms) < COOLDOWN_MS {
            let remaining_ms = COOLDOWN_MS.saturating_sub(now_ms.saturating_sub(self.last_saved_ms));
            if self.last_cooldown_log_ms == 0
                || now_ms.saturating_sub(self.last_cooldown_log_ms) >= COOLDOWN_LOG_INTERVAL_MS
            {
                self.last_cooldown_log_ms = now_ms;
                debug!(
                    remaining_ms,
                    signal = event.kind.as_str(),
                    "autoclip: detection skipped (cooldown)"
                );
            }
            return;
        }
        debug!(
            signal = event.kind.as_str(),
            delay_ms = POST_TRIGGER_DELAY_MS,
            "autoclip: detection scheduled"
        );
        self.pending = Some(PendingAutoClip {
            kind: event.kind,
            user_id: event.user_id,
            trigger_ms: event.timestamp_ms,
            due_ms: event.timestamp_ms.saturating_add(POST_TRIGGER_DELAY_MS),
            confidence: event.confidence,
            events: vec![event],
            logged_waiting_buffer: false,
            logged_waiting_in_flight: false,
        });
    }

    fn record_rms(&mut self, sec_ms: u64, rms: f32) {
        if let Some(last) = self.rms_history.back_mut()
            && last.0 / 1_000 == sec_ms / 1_000
        {
            last.1 = last.1.max(rms);
            return;
        }
        self.rms_history.push_back((sec_ms, rms));
        while self.rms_history.len() > RMS_HISTORY_CAP {
            self.rms_history.pop_front();
        }
    }

    /// Whether a scheduled auto-clip trigger is due right now (flushing trailing slots first).
    pub fn has_due(&mut self, now_ms: u64) -> bool {
        if !self.enabled {
            return false;
        }
        self.flush(now_ms);
        self.pending.as_ref().is_some_and(|p| now_ms >= p.due_ms)
    }

    /// Marks a due trigger as waiting on a missing video buffer; drops it if it exceeded `MAX_DEFER_MS`.
    /// Returns `true` if the trigger expired and was dropped.
    pub fn defer_for_no_buffer(&mut self, now_ms: u64) -> bool {
        let Some(pending) = self.pending.as_mut() else {
            return false;
        };
        if now_ms < pending.due_ms {
            return false;
        }
        if now_ms.saturating_sub(pending.due_ms) > MAX_DEFER_MS {
            let signal = pending.kind.as_str();
            self.pending = None;
            debug!(signal, "autoclip: detection dropped (no video buffer)");
            return true;
        }
        if !pending.logged_waiting_buffer {
            pending.logged_waiting_buffer = true;
            debug!(
                signal = pending.kind.as_str(),
                "autoclip: detection waiting (no video buffer)"
            );
        }
        false
    }

    /// Marks a due trigger as waiting on `MAX_SAVES_IN_FLIGHT`; returns `true` the first time it logs.
    pub fn note_deferred_in_flight(&mut self, now_ms: u64) -> bool {
        self.flush(now_ms);
        let Some(pending) = self.pending.as_mut() else {
            return false;
        };
        if now_ms < pending.due_ms {
            return false;
        }
        if !pending.logged_waiting_in_flight {
            pending.logged_waiting_in_flight = true;
            return true;
        }
        false
    }

    /// Returns a due auto-clip trigger once its 10-second post-trigger window completes.
    pub fn take_due(&mut self, now_ms: u64) -> Option<AutoClipTrigger> {
        if !self.enabled {
            return None;
        }
        self.flush(now_ms);
        let due = self.pending.as_ref()?.due_ms;
        if now_ms < due {
            return None;
        }
        let pending = self.pending.take()?;
        // The source can go away while a trigger waits. The buffer no longer holds that moment by the time one is back.
        if now_ms.saturating_sub(due) > MAX_DEFER_MS {
            debug!(
                signal = pending.kind.as_str(),
                "autoclip: detection dropped (too late)"
            );
            return None;
        }
        self.last_saved_ms = now_ms;
        let ideal_end = pending.due_ms;
        let ideal_start = ideal_end.saturating_sub(DEFAULT_TRIM_MS);
        let trim_start_ms = self.quietest_near(ideal_start, SMART_TRIM_RADIUS_MS);
        let trim_end_ms = self
            .quietest_near(ideal_end, SMART_TRIM_RADIUS_MS)
            .max(trim_start_ms.saturating_add(5_000));
        Some(AutoClipTrigger {
            kind: pending.kind,
            user_id: pending.user_id,
            trigger_ms: pending.trigger_ms,
            due_ms: pending.due_ms,
            trim_start_ms,
            trim_end_ms,
            confidence: pending.confidence,
            events: pending.events,
        })
    }

    fn quietest_near(&self, target_ms: u64, radius_ms: u64) -> u64 {
        let min_ms = target_ms.saturating_sub(radius_ms);
        let max_ms = target_ms.saturating_add(radius_ms);
        self.rms_history
            .iter()
            .filter(|(t, _)| *t >= min_ms && *t <= max_ms)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(target_ms, |(t, _)| *t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic PRNG for speech-like noise synthesis without external crates.
    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Self(seed.max(1))
        }

        fn next_f32(&mut self) -> f32 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            // Uniform in [-1, 1].
            ((x >> 40) as f32 / ((1u32 << 23) as f32)) - 1.0
        }
    }

    /// Generates a 20 ms (960 samples @ 48 kHz) frame of band-shaped speech-like noise
    /// scaled to the requested RMS level.
    fn speech_frame(rng: &mut Rng, target_rms: f32) -> [f32; 960] {
        let mut out = [0.0f32; 960];
        if target_rms <= 0.0 {
            return out;
        }
        let mut lp = 0.0f32;
        let mut sum_sq = 0.0f64;
        for (i, sample) in out.iter_mut().enumerate() {
            // Simple voice-band shaping (low-pass + fundamental pitch modulation ~140 Hz).
            let white = rng.next_f32();
            lp = lp * 0.72 + white * 0.28;
            let pitch = (i as f32 * std::f32::consts::TAU * 140.0 / 48_000.0).sin() * 0.35 + 0.65;
            let v = lp * pitch;
            *sample = v;
            sum_sq += f64::from(v) * f64::from(v);
        }
        let rms = (sum_sq / 960.0).sqrt() as f32;
        if rms > 1e-6 {
            let scale = target_rms / rms;
            for sample in &mut out {
                *sample = (*sample * scale).clamp(-1.0, 1.0);
            }
        }
        out
    }

    /// Pushes syllable-modulated speech (alternating voiced syllables and short gaps/pauses,
    /// stopping pushes during longer pauses just like a real VAD gate).
    fn push_syllable_speech(
        detector: &mut AutoClipDetector,
        rng: &mut Rng,
        user: u64,
        start_ms: u64,
        duration_ms: u64,
        mean_rms: f32,
        cadence_ms: (u64, u64),
    ) {
        let (syllable_ms, gap_ms) = cadence_ms;
        let cycle = syllable_ms + gap_ms;
        let mut t = start_ms;
        let end = start_ms + duration_ms;
        while t < end {
            let phase = (t - start_ms) % cycle;
            if phase < syllable_ms {
                // Smooth syllable envelope (rises quickly, tapers slightly at edges).
                let norm = phase as f32 / syllable_ms.max(1) as f32;
                let env = 0.8 + 0.35 * (norm * std::f32::consts::PI).sin();
                let jitter = 0.9 + 0.2 * (rng.next_f32() * 0.5 + 0.5);
                let frame = speech_frame(rng, mean_rms * env * jitter);
                detector.on_voice_samples(user, &frame, t);
            } else if gap_ms <= 200 {
                // Short intra-word dip still passes while VAD trailing hold is open.
                let frame = speech_frame(rng, mean_rms * 0.15);
                detector.on_voice_samples(user, &frame, t);
            }
            // Longer gaps: VAD closed, no samples pushed.
            t += 20;
        }
    }

    fn push_tone(detector: &mut AutoClipDetector, user: u64, start_ms: u64, secs: u64, amp: f32) {
        let chunk = vec![amp; 960]; // 20 ms at 48 kHz
        for step in 0..(secs * 50) {
            detector.on_voice_samples(user, &chunk, start_ms + step * 20);
        }
    }

    #[test]
    fn quiet_speech_does_not_trigger() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        push_tone(&mut detector, 42, 10_000, 10, 0.03);
        assert!(detector.take_due(35_000).is_none());
    }

    #[test]
    fn sustained_shouting_schedules_and_fires_after_post_delay() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        // Normal baseline speech for 5s, then 3s of shouting.
        push_tone(&mut detector, 42, 10_000, 5, 0.03);
        push_tone(&mut detector, 42, 15_000, 4, 0.22);
        // Not due yet immediately after the shout.
        assert!(detector.take_due(19_000).is_none());
        // Due after 10s post-trigger delay.
        let trigger = detector.take_due(30_000).expect("shout must trigger");
        assert_eq!(trigger.kind, SignalKind::Shouting);
        assert_eq!(trigger.user_id, Some(42));
        assert!(!trigger.events.is_empty());
    }

    #[test]
    fn group_excitement_triggers_laughter_and_respects_cooldown() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        let quiet = vec![0.025; 960];
        let hype = vec![0.095; 960];
        for step in 0..200u64 {
            let t = 5_000 + step * 20;
            detector.on_voice_samples(1, &quiet, t);
            detector.on_voice_samples(2, &quiet, t);
        }
        for step in 0..160u64 {
            let t = 9_000 + step * 20;
            detector.on_voice_samples(1, &hype, t);
            detector.on_voice_samples(2, &hype, t);
        }
        let first = detector.take_due(25_000).expect("group hype must trigger");
        assert_eq!(first.kind, SignalKind::Laughter);

        // Immediate second hype burst within cooldown must not schedule another clip.
        for step in 0..160u64 {
            let t = 26_000 + step * 20;
            detector.on_voice_samples(1, &hype, t);
            detector.on_voice_samples(2, &hype, t);
        }
        assert!(detector.take_due(45_000).is_none());
    }

    #[test]
    fn smart_trim_snaps_to_quietest_second() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        detector.record_rms(18_500, 0.20);
        detector.record_rms(19_500, 0.15);
        detector.record_rms(20_500, 0.01);
        detector.record_rms(21_500, 0.18);
        assert_eq!(detector.quietest_near(20_000, 5_000), 20_500);
    }

    #[test]
    fn normal_conversation_for_several_minutes_does_not_trigger() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        let mut rng = Rng::new(0xA1B2_C3D4_E5F6_0718);

        // 4 full minutes (240 s) of 3 speakers at realistic mic / AGC2 levels with pauses,
        // turn-taking, brief overlaps, and occasional slightly emphasized words.
        let speakers = [(101u64, 0.035f32), (202u64, 0.055f32), (303u64, 0.085f32)];
        let mut t = 1_000u64;
        let end_ms = 241_000u64;
        let mut turn = 0usize;

        while t < end_ms {
            let (uid, base) = speakers[turn % speakers.len()];
            // Sentence lasting 2.2-3.4 s with syllable modulation (180 ms voiced, 80 ms dip).
            let sentence_ms = 2_200 + ((turn as u64 * 370) % 1_200);
            push_syllable_speech(
                &mut detector,
                &mut rng,
                uid,
                t,
                sentence_ms,
                base,
                (180, 80),
            );

            // Every 5th turn, another speaker briefly overlaps ("yeah right") for 0.6 s at normal level.
            if turn.is_multiple_of(5) {
                let (other_uid, other_base) = speakers[(turn + 1) % speakers.len()];
                push_syllable_speech(
                    &mut detector,
                    &mut rng,
                    other_uid,
                    t + 800,
                    600,
                    other_base * 1.1,
                    (160, 60),
                );
            }

            // Every 7th turn, one slightly emphasized word (300 ms at +4 dB = 1.55x) inside the sentence.
            if turn.is_multiple_of(7) {
                push_syllable_speech(
                    &mut detector,
                    &mut rng,
                    uid,
                    t + sentence_ms,
                    300,
                    base * 1.55,
                    (300, 0),
                );
            }

            // Poll every second just like the real app loop.
            let next_t = t + sentence_ms + 700;
            let mut poll = t;
            while poll < next_t {
                assert!(
                    detector.take_due(poll).is_none(),
                    "normal conversation falsely triggered at {poll} ms (turn {turn})"
                );
                poll += 1_000;
            }
            t = next_t;
            turn += 1;
        }
        assert!(detector.take_due(end_ms + 15_000).is_none());
    }

    #[test]
    fn keyboard_noise_and_single_loud_word_do_not_trigger() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        let mut rng = Rng::new(0x55AA_1234_9988_7766);

        // Establish 6 s of normal baseline speech at 0.045 RMS.
        push_syllable_speech(&mut detector, &mut rng, 7, 1_000, 6_000, 0.045, (180, 80));

        // 5 s of loud mechanical keyboard clicks: 20 ms impulse at 0.32 every 160 ms.
        for step in 0..32u64 {
            let click_t = 8_000 + step * 160;
            let mut click = [0.0f32; 960];
            // 15 ms sharp transient inside a 20 ms frame (720 samples).
            for (i, sample) in click.iter_mut().take(720).enumerate() {
                let decay = 1.0 - (i as f32 / 720.0);
                *sample = rng.next_f32() * 0.45 * decay;
            }
            detector.on_voice_samples(7, &click, click_t);
            // Following 20 ms frame is quiet room floor (simulating open gate).
            let quiet = speech_frame(&mut rng, 0.004);
            detector.on_voice_samples(7, &quiet, click_t + 20);
        }
        assert!(
            detector.take_due(25_000).is_none(),
            "keyboard clicks must not trigger"
        );

        // Single loud word ("HEY!"): 360 ms at 0.24 straddling a 1-second boundary, then silence.
        push_syllable_speech(&mut detector, &mut rng, 7, 29_820, 360, 0.24, (360, 0));
        assert!(
            detector.take_due(45_000).is_none(),
            "single loud word must not trigger"
        );
    }

    #[test]
    fn agc_level_shouting_with_pause_and_trailing_silence_triggers() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        let mut rng = Rng::new(0xDEAD_BEEF_CAFE_0001);

        // Speaker talks normally for 10 s at AGC2-typical RMS (~0.075).
        // Under the old `max(baseline * 3.2, 0.13)` rule, baseline climbed to 0.075 -> bar 0.24,
        // making realistic AGC2 shouting (~0.16-0.20) unreachable.
        push_syllable_speech(&mut detector, &mut rng, 42, 1_000, 10_000, 0.075, (180, 80));

        // Realistic shout starting mid-second (12.40 s) with a 240 ms breath pause in the middle,
        // then AGC2 slightly attenuating the second half, followed by COMPLETE SILENCE (no more pushes).
        push_syllable_speech(&mut detector, &mut rng, 42, 12_400, 760, 0.19, (220, 40));
        // 240 ms breath pause: no pushes.
        push_syllable_speech(&mut detector, &mut rng, 42, 13_400, 760, 0.16, (220, 40));

        // No further voice samples arrive (VAD closed in silence!).
        // Polling at 15 s must flush the trailing slot and schedule the trigger without firing early.
        assert!(detector.take_due(15_000).is_none());
        assert!(detector.take_due(23_000).is_none());

        // After the 10-second post-trigger delay, the trigger fires cleanly.
        let trigger = detector
            .take_due(25_000)
            .expect("realistic AGC2 shout with pause and trailing silence must trigger");
        assert_eq!(trigger.kind, SignalKind::Shouting);
        assert_eq!(trigger.user_id, Some(42));
    }

    #[test]
    fn a_trigger_left_waiting_without_a_source_is_not_saved_later() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        let mut rng = Rng::new(0x0BAD_CAFE_1234_5678);
        push_syllable_speech(&mut detector, &mut rng, 42, 1_000, 10_000, 0.075, (180, 80));
        push_syllable_speech(&mut detector, &mut rng, 42, 12_400, 1_600, 0.19, (220, 40));
        assert!(detector.take_due(15_000).is_none());
        assert!(detector.pending.is_some());

        // The stream ended before the trigger was due and another one starts minutes later.
        assert!(detector.take_due(200_000).is_none());
        assert!(detector.pending.is_none());
    }

    #[test]
    fn realistic_laughter_bursts_starting_mid_second_trigger() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        let mut rng = Rng::new(0x1357_2468_ABCD_EF01);

        // 8 s of normal speech at 0.045 RMS.
        push_syllable_speech(&mut detector, &mut rng, 99, 1_000, 8_000, 0.045, (180, 80));

        // Rhythmic laughter starting mid-second at 10.45 s: 5 "ha" bursts of 160 ms at 0.105 RMS
        // separated by 140 ms quiet inhales (0.012 RMS), then silence.
        for burst in 0..5u64 {
            let b_start = 10_450 + burst * 300;
            push_syllable_speech(&mut detector, &mut rng, 99, b_start, 160, 0.105, (160, 0));
            push_syllable_speech(
                &mut detector,
                &mut rng,
                99,
                b_start + 160,
                140,
                0.012,
                (140, 0),
            );
        }

        // Not due immediately.
        assert!(detector.take_due(14_000).is_none());
        // Fires after 10 s post-trigger delay even with no further voice pushed.
        let trigger = detector
            .take_due(23_000)
            .expect("rhythmic laughter bursts must trigger");
        assert_eq!(trigger.kind, SignalKind::Laughter);
        assert_eq!(trigger.user_id, Some(99));
    }

    #[test]
    fn multi_speaker_realistic_group_reaction_triggers() {
        let mut detector = AutoClipDetector::default();
        detector.set_enabled(true);
        let mut rng = Rng::new(0x2468_ACE0_1357_9BDF);

        // Three speakers with very different normal mic levels.
        push_syllable_speech(&mut detector, &mut rng, 1, 1_000, 7_000, 0.030, (180, 80));
        push_syllable_speech(&mut detector, &mut rng, 2, 1_200, 7_000, 0.055, (180, 80));
        push_syllable_speech(&mut detector, &mut rng, 3, 1_400, 7_000, 0.080, (180, 80));

        // Speakers 1 and 2 react simultaneously at ~1.9x their own baselines for 1.2 s
        // (neither shouts long/loud enough alone for solo shout, but together they trigger group reaction).
        push_syllable_speech(&mut detector, &mut rng, 1, 10_200, 1_100, 0.068, (180, 60));
        push_syllable_speech(&mut detector, &mut rng, 2, 10_400, 1_100, 0.105, (180, 60));

        assert!(detector.take_due(13_000).is_none());
        let trigger = detector
            .take_due(22_500)
            .expect("two speakers reacting together must trigger");
        assert_eq!(trigger.kind, SignalKind::Laughter);
    }
}
