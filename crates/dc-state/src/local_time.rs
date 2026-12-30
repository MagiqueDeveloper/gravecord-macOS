//! Local times for what is drawn again and again. `with_timezone(&Local)` asks Windows for the time zone on every call
//! (`GetTimeZoneInformationForYear`), and the system sometimes holds that call for more than 100 ms. A chat with a
//! playing GIF draws its rows many times a second, so the zone is asked once for each quarter of an hour that is shown.
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, FixedOffset, Local, Utc};

/// Every zone's offset holds for at least a quarter of an hour.
const SLOT_SECONDS: i64 = 15 * 60;
/// A zone changed in the system settings is seen after this long.
const KEPT: Duration = Duration::from_secs(60);
const MOST_SLOTS: usize = 1024;

#[derive(Default)]
struct Offsets {
    since: Option<Instant>,
    known: HashMap<i64, FixedOffset>,
}

impl Offsets {
    fn at(
        &mut self,
        time: DateTime<Utc>,
        now: Instant,
        ask: impl FnOnce(DateTime<Utc>) -> FixedOffset,
    ) -> FixedOffset {
        let old = self
            .since
            .is_none_or(|since| now.saturating_duration_since(since) >= KEPT);
        if old || self.known.len() >= MOST_SLOTS {
            self.known.clear();
            self.since = Some(now);
        }
        *self
            .known
            .entry(time.timestamp().div_euclid(SLOT_SECONDS))
            .or_insert_with(|| ask(time))
    }
}

thread_local! {
    static OFFSETS: RefCell<Offsets> = RefCell::default();
}

/// `time` on the local clock.
pub fn local(time: DateTime<Utc>) -> DateTime<Local> {
    let offset = OFFSETS.with_borrow_mut(|offsets| {
        offsets.at(time, Instant::now(), |time| {
            *time.with_timezone(&Local).offset()
        })
    });
    DateTime::from_naive_utc_and_offset(time.naive_utc(), offset)
}

/// `Local::now()` with the kept offset.
pub fn local_now() -> DateTime<Local> {
    local(Utc::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_drawn_again_do_not_ask_for_the_zone_again() {
        let mut offsets = Offsets::default();
        let start = Instant::now();
        let mut asked = 0;
        let mut draw = |after: Duration| {
            let before = asked;
            for row in 0..20 {
                let time = DateTime::from_timestamp(1_790_000_000 + row * 3600, 0).unwrap();
                let offset = offsets.at(time, start + after, |_| {
                    asked += 1;
                    FixedOffset::east_opt(3 * 3600).unwrap()
                });
                assert_eq!(offset.local_minus_utc(), 3 * 3600);
            }
            asked - before
        };
        assert_eq!(draw(Duration::ZERO), 20);
        for frame in 1..100 {
            assert_eq!(draw(Duration::from_millis(frame * 50)), 0);
        }
        // A zone changed meanwhile is picked up.
        assert_eq!(draw(KEPT), 20);
    }

    #[test]
    fn the_kept_offset_is_the_zone_s_own_all_year() {
        for hour in 0..24 * 366 {
            let time = DateTime::from_timestamp(1_767_225_600 + hour * 3600 + 1799, 0).unwrap();
            let expected = time.with_timezone(&Local);
            assert_eq!(local(time), expected);
            assert_eq!(local(time).naive_local(), expected.naive_local());
        }
    }

    #[test]
    fn the_kept_slots_stay_bounded() {
        let mut offsets = Offsets::default();
        let now = Instant::now();
        for slot in 0..5000 {
            let time = DateTime::from_timestamp(slot * SLOT_SECONDS, 0).unwrap();
            offsets.at(time, now, |_| FixedOffset::east_opt(0).unwrap());
            assert!(offsets.known.len() <= MOST_SLOTS);
        }
    }
}
