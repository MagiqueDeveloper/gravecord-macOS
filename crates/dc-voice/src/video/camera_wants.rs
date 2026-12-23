//! Per-camera quality preferences for calls (modules 921747 and 777636).
//! Go Live has its own connection, negotiation and video budget.
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;
use tokio::time::Instant;

/// The whole call has no visible output sink. The renderer already
/// accounts for the popout and overlay. Keep the subscription during
/// short switches (getOffscreenTimeoutMs, module 921747).
pub(crate) struct Offscreen {
    since: Option<Instant>,
    grace: Duration,
}

impl Offscreen {
    pub(crate) fn new(stage: bool) -> Self {
        Self {
            since: None,
            grace: Duration::from_secs(if stage { 120 } else { 30 }),
        }
    }

    pub(crate) fn grace(&self) -> Duration {
        self.grace
    }

    pub(crate) fn expired(&mut self, hidden: bool, now: Instant) -> bool {
        if !hidden {
            self.since = None;
            return false;
        }
        now.saturating_duration_since(*self.since.get_or_insert(now)) >= self.grace
    }
}

/// The 16:9 encoder sizes produced by module 4511 for the 1280 × 720 budget
/// in 731854. The level falls by ten only when the size changes. A desktop
/// client starts with the largest level that fits all visible cameras.
const LEVELS: [(u8, u32, u32); 9] = [
    (100, 1280, 720),
    (90, 896, 504),
    (80, 672, 378),
    (70, 640, 360),
    (60, 512, 288),
    (50, 416, 234),
    (40, 384, 216),
    (30, 320, 180),
    (20, 256, 144),
];
const BUDGET: u32 = LEVELS[0].1 * LEVELS[0].2;

fn grid_level(cameras: usize) -> u8 {
    LEVELS
        .iter()
        .find(|(_, w, h)| cameras <= (BUDGET / (w * h)) as usize)
        .map_or(20, |level| level.0)
}

/// The camera's share of the encoder budget (466376, getVideoQuality).
/// A smaller request must never raise a rate restricted by congestion.
pub(crate) fn encoder_limit(level: u8, floor: u32, maximum: u32) -> u32 {
    let (_, width, height) = LEVELS
        .iter()
        .copied()
        .find(|&(threshold, _, _)| level >= threshold)
        .unwrap_or(LEVELS[LEVELS.len() - 1]);
    let fraction = u64::from(maximum) * u64::from(width * height) / u64::from(BUDGET);
    (fraction as u32).max(floor)
}

#[derive(Debug, Default)]
pub(crate) struct Preferences {
    pub(crate) disabled: BTreeSet<u64>,
    pub(crate) focus: Option<u64>,
    /// People whose camera's tile is scrolled out of view while the rest of the call shows.
    pub(crate) offscreen: BTreeSet<u64>,
    /// Since when each of them is out of view (`offscreenUsers`).
    pub(crate) since: BTreeMap<u64, Instant>,
    /// Those not asked for any more (`offscreenDisabledUsers`).
    pub(crate) resting: BTreeSet<u64>,
}

/// How many cameras out of view stay subscribed for a short scroll back (`addLru`, module 921747).
const KEPT_OFFSCREEN: usize = 3;

/// Op 15 carries one default level and numeric SSRC overrides. User
/// preferences are keyed by user ID, even when the sender changes SSRC.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Wants {
    pub(crate) any: u8,
    pub(crate) overrides: BTreeMap<u32, u8>,
}

impl Wants {
    pub(crate) fn level(&self, ssrc: u32) -> u8 {
        self.overrides.get(&ssrc).copied().unwrap_or(self.any)
    }

    /// Select one rendition per camera. Zero the other active video SSRCs
    /// explicitly so that "any" cannot subscribe to them as well (921747).
    /// Neither voice nor the recovery SSRCs are video subscriptions.
    pub(crate) fn select_layer(&mut self, current: u32, layers: &[crate::signal::AnnouncedStream]) {
        if layers.len() < 2 {
            return;
        }
        let target = self.level(current);
        let chosen = layers
            .iter()
            .filter(|layer| layer.quality <= u32::from(target))
            .max_by_key(|layer| (layer.quality, layer.ssrc == current))
            .or_else(|| layers.iter().min_by_key(|layer| layer.quality))
            .map(|layer| layer.ssrc);
        for layer in layers {
            let value = if Some(layer.ssrc) == chosen {
                target
            } else {
                0
            };
            if value == self.any {
                self.overrides.remove(&layer.ssrc);
            } else {
                self.overrides.insert(layer.ssrc, value);
            }
        }
    }
}

impl Preferences {
    /// `updateOffscreenUsers` of module 921747: a camera out of view rests after `grace`, or at once while more than
    /// three wait, the one out of view the longest first; back in view it is asked for at once.
    pub(crate) fn rest_offscreen(&mut self, grace: Duration, now: Instant) {
        let offscreen = &self.offscreen;
        self.since.retain(|user, _| offscreen.contains(user));
        self.resting.retain(|user| offscreen.contains(user));
        let mut waiting = Vec::new();
        for &user in offscreen {
            let since = *self.since.entry(user).or_insert(now);
            if self.resting.contains(&user) {
                continue;
            }
            if now.saturating_duration_since(since) >= grace {
                self.resting.insert(user);
            } else {
                waiting.push((since, user));
            }
        }
        waiting.sort_unstable();
        let over = waiting.len().saturating_sub(KEPT_OFFSCREEN);
        self.resting
            .extend(waiting.into_iter().take(over).map(|(_, user)| user));
    }

    pub(crate) fn wants(&self, sources: impl Iterator<Item = (u64, u32)> + Clone) -> Wants {
        let count = sources
            .clone()
            .filter(|(user, _)| !self.disabled.contains(user))
            .count();
        let any = grid_level(count);
        let mut overrides = BTreeMap::new();
        for (user, ssrc) in sources {
            if self.disabled.contains(&user) || self.resting.contains(&user) {
                overrides.insert(ssrc, 0);
            } else if self.focus == Some(user) && any != 100 {
                overrides.insert(ssrc, 100);
            }
        }
        Wants { any, overrides }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_switches_do_not_halt_cameras_and_visible_views_resume_immediately() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        for (stage, grace) in [(false, 30), (true, 120)] {
            let mut timer = Offscreen::new(stage);
            assert!(!timer.expired(true, start));
            assert!(!timer.expired(true, at(grace - 1)));
            assert!(!timer.expired(false, at(grace)));
            assert!(!timer.expired(true, at(grace + 1)));
            assert!(timer.expired(true, at(grace * 2 + 1)));
            assert!(!timer.expired(false, at(grace * 2 + 1)));
        }
    }

    #[test]
    fn cameras_out_of_view_rest_and_come_back_at_once() {
        let start = Instant::now();
        let grace = Duration::from_secs(30);
        let mut prefs = Preferences::default();
        let sources = || (1..=6).map(|user| (user, user as u32 * 10));
        let off = |prefs: &Preferences| -> Vec<u32> {
            prefs.wants(sources()).overrides.into_keys().collect()
        };
        prefs.offscreen = BTreeSet::from([5]);
        prefs.rest_offscreen(grace, start);
        assert!(off(&prefs).is_empty(), "a short scroll keeps the camera");
        // More than three out of view: the one gone the longest rests at once.
        let later = start + Duration::from_secs(1);
        prefs.offscreen = BTreeSet::from([2, 3, 4, 5]);
        prefs.rest_offscreen(grace, later);
        assert_eq!(off(&prefs), [50]);
        let wants = prefs.wants(sources());
        assert_eq!(wants.level(50), 0);
        assert_eq!(
            wants.any,
            grid_level(6),
            "the level counts the resting ones too"
        );
        // Back in view.
        prefs.offscreen = BTreeSet::from([2, 3, 4]);
        prefs.rest_offscreen(grace, later);
        assert!(off(&prefs).is_empty());
        prefs.rest_offscreen(grace, later + grace);
        assert_eq!(off(&prefs), [20, 30, 40]);
        prefs.offscreen.clear();
        prefs.rest_offscreen(grace, later + grace);
        assert!(off(&prefs).is_empty());
    }

    #[test]
    fn quality_counts_enabled_cameras_and_keeps_one_at_full_size() {
        let expected = [
            100, 100, 90, 80, 70, 60, 60, 50, 50, 50, 40, 40, 30, 30, 30, 30, 30, 20,
        ];
        for (count, level) in expected.into_iter().enumerate() {
            assert_eq!(grid_level(count), level, "count {count}");
        }
        assert_eq!(grid_level(usize::MAX), 20);
    }

    #[test]
    fn preferences_follow_the_person_across_new_ssrcs_and_do_not_disable_a_voice() {
        let mut prefs = Preferences::default();
        let wants = prefs.wants([(7, 110), (9, 210)].into_iter());
        assert_eq!(wants.any, 90);
        assert!(wants.overrides.is_empty());
        prefs.focus = Some(9);
        let wants = prefs.wants([(7, 110), (9, 210)].into_iter());
        assert_eq!(wants.overrides, BTreeMap::from([(210, 100)]));
        prefs.disabled.insert(9);
        let wants = prefs.wants([(7, 110), (9, 220)].into_iter());
        assert_eq!(wants.any, 100);
        assert_eq!(wants.overrides, BTreeMap::from([(220, 0)]));
        prefs.disabled.insert(7);
        let wants = prefs.wants([(7, 120), (9, 230)].into_iter());
        assert_eq!(wants.overrides, BTreeMap::from([(120, 0), (230, 0)]));
        let wants = prefs.wants([].into_iter());
        assert_eq!(wants.any, 100);
        assert!(wants.overrides.is_empty());
    }

    #[test]
    fn camera_ceiling_matches_the_requested_rung_and_floor() {
        let cap = |level| encoder_limit(level, 150_000, 2_500_000);
        assert_eq!(cap(100), 2_500_000);
        assert_eq!(cap(90), 1_225_000);
        assert_eq!(cap(95), cap(90));
        assert_eq!(cap(70), 625_000);
        assert_eq!(cap(20), 150_000);
        assert_eq!(cap(1), 150_000);
    }
}
