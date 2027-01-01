//! Bounded RTP ordering before video reassembly. Only encrypted payloads are retained.
//!
//! Adapted from Serein `crates/discord-voice/src/video_reorder.rs` (MIT OR Apache-2.0); the NACK body comes from
//! `rtp::nack`. The request timing follows libwebrtc's NACK requester, which the native engine runs: a hole is asked
//! for when it is seen, again every round trip, and the wait before a first request follows the path's reordering.
use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};
use tokio::time::Instant;

/// Packets a hole may hold back before the window gives up on the chain: libwebrtc's `kPacketBufferMaxSize` of 2048
/// (`video/rtp_video_stream_receiver2.cc`), which clears its packet buffer and asks for a keyframe only past that. At
/// 512 a single loss during a 1440p60 keyframe overflowed the window and cost a keyframe request.
const MAX_PACKETS: u64 = 2048;
/// The same packets at a 1200-byte RTP payload, as a memory bound.
const MAX_BYTES: usize = MAX_PACKETS as usize * 1200;
const MAX_PAYLOAD: usize = 4096;
const REPAIR_AGE: Duration = Duration::from_millis(120);
const MAX_REPAIR_AGE: Duration = Duration::from_millis(400);
/// The same for a slow path: a request and two retries must fit, and at a round trip of 134 ms the second retry comes
/// 402 ms after the hole. Giving up just before it costs a keyframe and a frozen picture instead.
const MAX_SLOW_REPAIR_AGE: Duration = Duration::from_millis(600);
/// And for a path whose ping alone needs more than that.
const MAX_FAR_REPAIR_AGE: Duration = Duration::from_millis(900);
const REPAIR_HEADROOM: Duration = Duration::from_millis(40);
const HISTORY_AGE: Duration = Duration::from_secs(1);
/// A hole is asked for at once when a packet after it arrives, unless reordering on this path usually fills it; past
/// this age it is asked for anyway.
const REORDER_GRACE: Duration = Duration::from_millis(10);
/// The round trip assumed before any repair was seen (libwebrtc's `kDefaultRtt` of the NACK requester).
const DEFAULT_RTT: Duration = Duration::from_millis(100);
const MIN_RTT: Duration = Duration::from_millis(10);
/// Requests per hole (libwebrtc's `kMaxNackRetries`); the repair budget usually ends them first.
const MAX_ATTEMPTS: u8 = 10;
/// Reorder distances remembered for the wait before a first request.
const REORDER_SAMPLES: usize = 64;
const MAX_REQUESTS: usize = 64;
/// A backward sequence jump larger than this (up to half the 16-bit space) indicates a stream restart
/// rather than a late or duplicate packet.
pub(crate) const BACKWARD_RESTART_THRESHOLD: u16 = 10_000;

pub(crate) struct Packet {
    pub sequence: u16,
    pub timestamp: u32,
    pub marker: bool,
    pub payload: Vec<u8>,
}

struct Missing {
    since: Instant,
    /// The newest sequence number when the hole was seen.
    seen_at: u64,
    first_sent: Option<Instant>,
    last_sent: Option<Instant>,
    /// The request before the last one.
    previous_sent: Option<Instant>,
    attempts: u8,
}

#[derive(Default)]
pub(crate) struct Window {
    next: Option<u64>,
    packets: BTreeMap<u64, Packet>,
    missing: BTreeMap<u64, Missing>,
    // Metadata only, so late authenticated repairs can inform subsequent holes without
    // resurrecting discarded pictures. Both item count and lifetime are bounded.
    expired: VecDeque<(u64, Missing)>,
    repair_age: Option<Duration>,
    bytes: usize,
    /// The newest extended sequence number received.
    newest: u64,
    /// How far behind the newest packet out-of-order packets arrived without being asked for.
    reorder: VecDeque<u16>,
    /// Smoothed time from a first request to its repair.
    rtt: Option<Duration>,
    /// That time came from a repair asked for more than once: the first clear answer replaces it.
    guessed: bool,
    /// What a packet takes to the server and back at the least, once a ping has told.
    pub path: Option<Duration>,
    pub repaired: u64,
    pub expired_packets: u64,
    pub late_packets: u64,
    /// Packets refused because the window no longer waits for them: already there, given up on, or older than it.
    pub stale_packets: u64,
    pub response_ms: u64,
}

impl Window {
    /// Starts the ordering over at the next packet as a new window does, with every learned wait back at its start,
    /// but the running counts go on, so the receive logs read across a resync. A learned wait outliving the resync
    /// kept retries too far apart on a drained congested link (the `lossy` congested-link runs).
    pub fn restart(&mut self) {
        *self = Self {
            repaired: self.repaired,
            expired_packets: self.expired_packets,
            late_packets: self.late_packets,
            stale_packets: self.stale_packets,
            response_ms: self.response_ms,
            path: self.path,
            ..Self::default()
        };
    }

    /// Whether `sequence` is older than every packet the window still waits for, yet close enough not to be a
    /// sequence restart: a straggler.
    pub fn is_behind(&self, sequence: u16) -> bool {
        self.next.is_some_and(|next| {
            let behind = (next as u16).wrapping_sub(sequence);
            sequence.wrapping_sub(next as u16) >= 32768 && behind <= BACKWARD_RESTART_THRESHOLD
        })
    }

    #[cfg(test)]
    pub fn budget_ms(&self) -> u64 {
        self.budget().as_millis() as u64
    }
    /// How long a hole is waited for: what repairs have taken so far, and once a round trip is known at least three
    /// of them, so a request and two retries fit.
    fn budget(&self) -> Duration {
        let learned = self.repair_age.unwrap_or(REPAIR_AGE);
        let path = self.path.unwrap_or(Duration::ZERO);
        let three = |rtt: Duration| rtt * 3 + REPAIR_HEADROOM;
        let most = three(path).clamp(MAX_SLOW_REPAIR_AGE, MAX_FAR_REPAIR_AGE);
        let trips = self.rtt.or(self.path).map_or(Duration::ZERO, |rtt| {
            three(rtt.max(path)).min(most)
        });
        learned.max(trips)
    }
    pub fn rtt(&self) -> Duration {
        self.rtt
            .unwrap_or(DEFAULT_RTT)
            .max(self.path.unwrap_or(Duration::ZERO))
    }
    /// Later packets a first request waits for: one more than the furthest an unrequested packet has turned up late
    /// recently. `None` until reordering has been seen often enough to know; then only the time grace applies.
    fn reorder_wait(&self) -> Option<u64> {
        if self.reorder.len() < 8 {
            return None;
        }
        self.reorder
            .iter()
            .max()
            .map(|furthest| u64::from(*furthest) + 1)
    }
    fn prune_history(&mut self, now: Instant) {
        self.expired
            .retain(|(_, missing)| now.saturating_duration_since(missing.since) < HISTORY_AGE);
    }
    fn observe_repair(&mut self, missing: &Missing, now: Instant) {
        let Some(requested) = missing.first_sent else {
            return;
        };
        let since = |at: Instant| now.saturating_duration_since(at).max(MIN_RTT);
        if missing.attempts == 1 {
            let sample = since(requested);
            // Sooner than the path allows: the packet was only late, and the request had nothing to do with it. Learned
            // as a round trip it made every later request come too soon and the wait end too early.
            if self.path.is_some_and(|path| sample * 100 < path * 85) {
                return;
            }
            // Down faster than up: a congested link that has drained must not be asked at the pace of its queue.
            self.rtt = Some(match self.rtt {
                Some(rtt) if !self.guessed && sample < rtt => (rtt * 2 + sample) / 3,
                Some(rtt) if !self.guessed => (rtt * 7 + sample) / 8,
                _ => sample,
            });
            self.guessed = false;
        } else if let (Some(last), Some(previous)) = (missing.last_sent, missing.previous_sent) {
            // Which request it answers is not known. When the path is slower than the time between requests that is so
            // for every repair, and waiting for a clear one would keep the first guess for good. But a repair that
            // comes sooner after the last request than a round trip takes answers one before it.
            let sample = since(previous);
            if since(last) * 100 < self.rtt() * 85 && sample > self.rtt() {
                self.rtt = Some(sample.min(MAX_REPAIR_AGE));
                self.guessed = true;
            }
        }
        // This is an observed response to a requested hole, not a proven network RTT:
        // natural reordering and retransmission retries can also fill that hole.
        self.response_ms = self
            .response_ms
            .max(now.saturating_duration_since(requested).as_millis() as u64);
        let budget = (now.saturating_duration_since(missing.since) + REPAIR_HEADROOM)
            .clamp(REPAIR_AGE, MAX_REPAIR_AGE);
        self.repair_age = Some(self.repair_age.unwrap_or(REPAIR_AGE).max(budget));
    }
    /// Returns true when a resource/discontinuity bound forces reference-chain recovery.
    pub fn push(
        &mut self,
        sequence: u16,
        timestamp: u32,
        marker: bool,
        payload: &[u8],
        now: Instant,
    ) -> bool {
        self.prune_history(now);
        let next = *self.next.get_or_insert(u64::from(sequence));
        let distance = sequence.wrapping_sub(next as u16);
        if distance >= 32768 {
            let behind = (next as u16).wrapping_sub(sequence);
            if behind > BACKWARD_RESTART_THRESHOLD {
                tracing::debug!(
                    from = next as u16,
                    to = sequence,
                    behind,
                    "video sequence number restart behind reorder window"
                );
                let restarted = u64::from(sequence);
                self.packets.clear();
                self.missing.clear();
                self.expired.clear();
                self.bytes = 0;
                self.next = Some(restarted);
                self.newest = restarted;
                if payload.len() > MAX_PAYLOAD {
                    self.next = Some(restarted + 1);
                    return true;
                }
                self.bytes = payload.len();
                self.packets.insert(
                    restarted,
                    Packet {
                        sequence,
                        timestamp,
                        marker,
                        payload: payload.to_vec(),
                    },
                );
                return true;
            }
            let behind = u64::from(behind);
            if let Some(old) = next.checked_sub(behind)
                && let Some(index) = self.expired.iter().position(|(known, _)| *known == old)
            {
                let (_, missing) = self.expired.remove(index).expect("known expired hole");
                self.late_packets += 1;
                self.observe_repair(&missing, now);
            }
            self.stale_packets += 1;
            return false;
        } // Old or duplicate, including expired RTX.
        let extended = next + u64::from(distance);
        if self.packets.contains_key(&extended) {
            self.stale_packets += 1;
            return false;
        }
        let budget = self.budget();
        if self
            .missing
            .get(&extended)
            .is_some_and(|missing| now.saturating_duration_since(missing.since) >= budget)
        {
            self.stale_packets += 1;
            return false;
        }
        let reset = u64::from(distance) >= MAX_PACKETS
            || self.bytes + payload.len() > MAX_BYTES
            || payload.len() > MAX_PAYLOAD;
        if reset {
            self.packets.clear();
            self.missing.clear();
            self.expired.clear();
            self.bytes = 0;
            self.next = Some(extended);
            self.newest = extended;
        }
        if payload.len() > MAX_PAYLOAD {
            self.next = Some(extended + 1);
            return true;
        }
        let newest = self.newest.max(extended);
        for missing in self.next.unwrap()..extended {
            if !self.packets.contains_key(&missing) {
                self.missing.entry(missing).or_insert(Missing {
                    since: now,
                    seen_at: newest,
                    first_sent: None,
                    last_sent: None,
                    previous_sent: None,
                    attempts: 0,
                });
            }
        }
        if let Some(missing) = self.missing.remove(&extended) {
            if missing.first_sent.is_none() {
                // Reordering filled it before anyone asked.
                if self.reorder.len() == REORDER_SAMPLES {
                    self.reorder.pop_front();
                }
                let behind = self
                    .newest
                    .saturating_sub(extended)
                    .min(u64::from(u16::MAX));
                self.reorder.push_back(behind as u16);
            } else {
                self.repaired += 1;
            }
            self.observe_repair(&missing, now);
        }
        self.newest = newest;
        self.bytes += payload.len();
        self.packets.insert(
            extended,
            Packet {
                sequence,
                timestamp,
                marker,
                payload: payload.to_vec(),
            },
        );
        reset
    }

    /// Ordered packets have no added delay. Holes start with 120 ms and learn from
    /// requested repairs, up to 400 ms, or 600 ms on a slow path. Expiry advances even without new RTP.
    pub fn pop(&mut self, now: Instant) -> (Option<Packet>, bool) {
        self.prune_history(now);
        let Some(mut next) = self.next else {
            return (None, false);
        };
        let mut lost = false;
        if !self.packets.contains_key(&next) {
            let budget = self.budget();
            let expired = self
                .missing
                .get(&next)
                .is_some_and(|missing| now.saturating_duration_since(missing.since) >= budget);
            if !expired {
                return (None, false);
            }
            let Some((&first, _)) = self.packets.first_key_value() else {
                return (None, false);
            };
            next = first;
            while self
                .missing
                .first_key_value()
                .is_some_and(|(sequence, _)| *sequence < next)
            {
                let hole = self.missing.pop_first().expect("expired hole exists");
                self.expired_packets += 1;
                if self.expired.len() == MAX_PACKETS as usize {
                    self.expired.pop_front();
                }
                self.expired.push_back(hole);
            }
            lost = true;
        }
        let packet = self.packets.remove(&next).expect("ordered packet exists");
        self.bytes -= packet.payload.len();
        self.next = Some(next + 1);
        (Some(packet), lost)
    }

    /// RFC 4585 Generic NACK (FMT=1/PT=205) for the holes that are due now; never advertises bandwidth. A hole is
    /// first asked for `REORDER_GRACE` after it was seen, or earlier once more later packets passed it than reordering
    /// on this path has ever delayed one; it is asked again every round trip until it is repaired or its budget runs
    /// out, as libwebrtc's NACK requester does. At most 64 numbers a call.
    /// Cheap to call on every arrival: it returns `None` when nothing is due.
    pub fn nack(&mut self, sender: u32, media: u32, now: Instant) -> Option<([u8; 8], Vec<u8>)> {
        let budget = self.budget();
        let rtt = self.rtt();
        let wait = self.reorder_wait();
        let newest = self.newest;
        let mut requests = Vec::new();
        for (&sequence, missing) in &mut self.missing {
            let age = now.saturating_duration_since(missing.since);
            if age >= budget || missing.attempts >= MAX_ATTEMPTS {
                continue;
            }
            let due = match missing.last_sent {
                None => {
                    age >= REORDER_GRACE
                        || wait.is_some_and(|wait| newest.max(missing.seen_at) > sequence + wait)
                }
                Some(at) => now.saturating_duration_since(at) >= rtt,
            };
            if !due {
                continue;
            }
            requests.push(sequence as u16);
            missing.first_sent.get_or_insert(now);
            missing.previous_sent = missing.last_sent.replace(now);
            missing.attempts += 1;
            if requests.len() == MAX_REQUESTS {
                break;
            }
        }
        crate::rtp::nack(sender, media, &requests)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const RETRY: Duration = Duration::from_millis(40);
    #[test]
    fn a_restart_starts_over_like_a_new_window_but_keeps_the_counts() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut window = Window::default();
        window.push(1, 1, true, &[1], at(0));
        window.push(3, 3, true, &[3], at(0));
        assert!(window.nack(7, 9, at(20)).is_some());
        window.push(2, 2, true, &[2], at(100));
        assert!(window.budget_ms() > REPAIR_AGE.as_millis() as u64);
        assert_eq!(window.repaired, 1);
        window.restart();
        assert_eq!(window.budget_ms(), REPAIR_AGE.as_millis() as u64);
        assert_eq!(window.rtt, None);
        assert_eq!(window.repaired, 1, "the counts go on");
        assert!(window.pop(at(400)).0.is_none(), "the old packets are gone");
        window.push(900, 9, true, &[9], at(400));
        assert_eq!(window.pop(at(400)).0.map(|p| p.sequence), Some(900));
    }

    #[test]
    fn late_requested_repair_teaches_subsequent_holes_without_replaying_old_pictures() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut window = Window::default();
        window.push(65534, 1, true, &[1], at(0));
        window.pop(at(0));
        window.push(0, 3, true, &[3], at(10));
        assert!(window.nack(7, 9, at(20)).is_some());
        assert!(window.pop(at(130)).1);
        assert_eq!(window.expired_packets, 1);
        window.push(65535, 2, true, &[2], at(190));
        assert!(window.pop(at(190)).0.is_none());
        assert_eq!(
            (window.late_packets, window.response_ms, window.budget_ms()),
            (1, 170, 550),
            "a 170 ms round trip: three of them and the headroom"
        );
        assert_eq!(window.rtt(), Duration::from_millis(170));
        window.push(65535, 2, true, &[2], at(191)); // Duplicate late RTX cannot train twice.
        assert_eq!(window.late_packets, 1);
        window.push(1, 4, true, &[4], at(200));
        assert_eq!(window.pop(at(200)).0.unwrap().sequence, 1); // Intact packets never wait.
        window.push(3, 6, true, &[6], at(210));
        assert!(window.nack(7, 9, at(230)).is_some());
        assert!(window.pop(at(350)).0.is_none());
        window.push(2, 5, true, &[5], at(390));
        for sequence in [2, 3] {
            let (packet, lost) = window.pop(at(390));
            assert_eq!(packet.unwrap().sequence, sequence);
            assert!(!lost);
        }
        assert_eq!(window.repaired, 1);
    }
    /// A path slower than the 100 ms first assumed: every repair comes after a second request, and the round trip has to
    /// be learned all the same. Without it a repair that was lost itself was given up on after 192 ms, and every one of
    /// those cost a keyframe and a frozen picture.
    #[test]
    fn a_path_slower_than_the_first_guess_is_learned() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        for trip in [134, 180, 220, 330] {
            let mut window = Window::default();
            window.push(0, 0, true, &[0], at(0));
            window.pop(at(0));
            // A hole every second, repaired a round trip after its first request.
            for hole in 0..6u64 {
                let (lost, from) = (1 + hole as u16 * 2, 1000 * (hole + 1));
                window.push(lost + 1, 0, true, &[0], at(from));
                let mut asked = None;
                for ms in from..from + 600 {
                    if window.nack(7, 9, at(ms)).is_some() {
                        asked.get_or_insert(ms);
                    }
                    if asked.is_some_and(|asked| ms == asked + trip) {
                        window.push(lost, 0, true, &[0], at(ms));
                    }
                    while window.pop(at(ms)).0.is_some() {}
                }
            }
            let learned = window.rtt().as_millis() as u64;
            assert!(learned.abs_diff(trip) <= 2, "{trip} ms learned as {learned}");
            assert!(window.budget_ms() >= (trip * 3 + 40).min(600) - 6);
        }
    }
    /// A packet that is merely late can come just after it was asked for. Taken for an answer, it taught a round trip of
    /// 20 ms on a path of 134.
    #[test]
    fn a_late_packet_does_not_teach_a_round_trip_shorter_than_the_path() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let trip = Duration::from_millis(134);
        let mut window = Window {
            path: Some(trip),
            ..Window::default()
        };
        assert_eq!((window.rtt(), window.budget_ms()), (trip, 442), "known before any repair");
        window.push(1, 1, true, &[1], at(0));
        window.push(3, 3, true, &[3], at(0));
        assert!(window.nack(7, 9, at(10)).is_some());
        window.push(2, 2, true, &[2], at(30));
        assert_eq!((window.rtt(), window.budget_ms()), (trip, 442));
        window.restart();
        assert_eq!(window.rtt(), trip);
        window.path = Some(Duration::from_millis(200));
        assert_eq!(window.budget_ms(), 640, "three trips of a far path");
    }
    #[test]
    fn repair_learning_requires_a_request_and_retains_bounded_expiring_metadata() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut window = Window::default();
        window.push(1, 1, true, &[1], at(0));
        window.pop(at(0));
        window.push(3, 3, true, &[3], at(0));
        window.pop(at(120));
        window.push(2, 2, true, &[2], at(500)); // No NACK was sent for this hole.
        assert_eq!(window.budget_ms(), 120);
        window.push(5, 5, true, &[5], at(500));
        window.nack(7, 9, at(520)).unwrap();
        window.pop(at(620));
        window.push(4, 4, true, &[4], at(1100));
        assert_eq!((window.response_ms, window.budget_ms()), (580, 600));
        // Even an observed longer response cannot make unrecoverable holes wait forever.
        for n in 0..3u16 {
            let now = at(1200 + u64::from(n) * 601);
            let first = 6 + n * 511;
            window.push(first + 510, 6, true, &[6], now);
            window.nack(7, 9, now + REORDER_GRACE).unwrap();
            assert!(
                window
                    .pop(now + MAX_SLOW_REPAIR_AGE - Duration::from_millis(1))
                    .0
                    .is_none()
            );
            assert!(window.pop(now + MAX_SLOW_REPAIR_AGE).1);
            assert!(window.expired.len() <= MAX_PACKETS as usize);
            assert_eq!(window.bytes, 0);
        }
        window.pop(at(4000));
        assert!(window.expired.is_empty());
        window.push(10, 1, true, &[1], at(4000));
        assert_eq!(window.budget_ms(), 600);
    }
    #[test]
    fn ordering_crosses_timestamps_and_sequence_wrap_without_delaying_intact_packets() {
        let now = Instant::now();
        let mut window = Window::default();
        assert!(!window.push(65534, 1, true, &[1], now));
        assert_eq!(window.pop(now).0.unwrap().sequence, 65534);
        window.push(1, 3, true, &[4], now);
        window.push(0, 2, true, &[3], now);
        assert!(window.pop(now).0.is_none());
        assert!(window.nack(7, 9, now).is_none());
        let (header, body) = window.nack(7, 9, now + REORDER_GRACE).unwrap();
        assert_eq!(header, [0x81, 205, 0, 3, 0, 0, 0, 7]);
        assert_eq!(body, [0, 0, 0, 9, 255, 255, 0, 0]);
        window.push(65535, 1, true, &[2], now + RETRY);
        for sequence in [65535, 0, 1] {
            let (packet, lost) = window.pop(now + RETRY);
            assert_eq!(packet.unwrap().sequence, sequence);
            assert!(!lost);
        }
        // 0 came by itself before anyone asked: reordering, not a repair.
        assert_eq!(window.repaired, 1);
        assert_eq!(window.reorder.len(), 1);
        assert!(window.nack(7, 9, now + RETRY).is_none());
        assert!(!window.push(65535, 1, true, &[9], now + RETRY));
        assert!(window.pop(now + RETRY).0.is_none());
    }
    #[test]
    fn timer_expires_unrepairable_holes_and_retries_stop() {
        let now = Instant::now();
        let mut window = Window::default();
        window.push(1, 1, true, &[1], now);
        window.pop(now);
        window.push(4, 2, true, &[4], now);
        // Asked after the reorder grace, then again a round trip (100 ms until one is measured) later.
        for ms in [10, 110] {
            let (header, body) = window.nack(7, 9, now + Duration::from_millis(ms)).unwrap();
            assert_eq!(&header[..4], &[0x81, 205, 0, 3]);
            assert_eq!(body, [0, 0, 0, 9, 0, 2, 0, 1]); // PID 2, BLP requests 3.
            assert!(
                window
                    .nack(7, 9, now + Duration::from_millis(ms + 1))
                    .is_none()
            );
        }
        assert!(
            window
                .pop(now + REPAIR_AGE - Duration::from_millis(1))
                .0
                .is_none()
        );
        let (packet, lost) = window.pop(now + REPAIR_AGE);
        assert!(lost);
        assert_eq!(packet.unwrap().sequence, 4);
        assert!(window.nack(7, 9, now + REPAIR_AGE).is_none());
        window.push(2, 1, true, &[2], now + REPAIR_AGE);
        assert!(window.pop(now + REPAIR_AGE).0.is_none());
    }
    #[test]
    fn holes_are_asked_for_at_once_where_reordering_is_known_and_retried_every_round_trip() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut window = Window::default();
        // Eight reordered pairs teach the window that a packet turns up at most one place late.
        let mut sequence = 0u16;
        for round in 0..8u64 {
            window.push(sequence, 1, true, &[1], at(round));
            window.push(sequence + 2, 1, true, &[1], at(round));
            window.push(sequence + 1, 1, true, &[1], at(round));
            while window.pop(at(round)).0.is_some() {}
            sequence += 3;
        }
        assert_eq!(window.reorder_wait(), Some(2));
        assert!(window.nack(7, 9, at(8)).is_none(), "nothing missing");
        // A hole is asked for once three packets passed it, without the 10 ms grace.
        window.push(sequence + 1, 1, true, &[1], at(20));
        window.push(sequence + 2, 1, true, &[1], at(20));
        assert!(window.nack(7, 9, at(20)).is_none(), "only two passed");
        window.push(sequence + 3, 1, true, &[1], at(20));
        let (_, body) = window.nack(7, 9, at(20)).unwrap();
        assert_eq!(&body[4..6], &sequence.to_be_bytes());
        // Repaired 30 ms later: the round trip is learned, and the next hole is retried after it.
        window.push(sequence, 1, true, &[1], at(50));
        assert_eq!(window.rtt(), Duration::from_millis(30));
        window.push(sequence + 5, 1, true, &[1], at(60));
        assert!(window.nack(7, 9, at(70)).is_some());
        assert!(window.nack(7, 9, at(99)).is_none());
        assert!(window.nack(7, 9, at(100)).is_some());
    }
    #[test]
    fn memory_discontinuity_and_feedback_are_bounded() {
        let now = Instant::now();
        let mut window = Window::default();
        window.push(0, 1, false, &[1], now);
        window.pop(now);
        let payload = vec![1; MAX_PAYLOAD];
        let full = 2 + (MAX_BYTES / MAX_PAYLOAD) as u16;
        for sequence in 2..full {
            assert!(!window.push(sequence, 1, false, &payload, now));
        }
        assert_eq!(window.bytes, MAX_BYTES);
        assert!(window.push(full, 1, true, &payload, now));
        assert_eq!(window.bytes, MAX_PAYLOAD);
        assert_eq!(window.pop(now).0.unwrap().sequence, full);
        let jump = full + 1 + MAX_PACKETS as u16;
        assert!(window.push(jump, 2, true, &[1], now));
        window.pop(now);
        assert!(!window.push(jump + MAX_PACKETS as u16, 3, true, &[1], now));
        let (_, body) = window.nack(7, 9, now + REORDER_GRACE).unwrap();
        assert!(body.len() <= 4 + MAX_REQUESTS * 4);
        assert!(window.missing.len() < MAX_PACKETS as usize);
        assert!(window.push(
            jump + MAX_PACKETS as u16 + 1,
            3,
            true,
            &vec![1; MAX_PAYLOAD + 1],
            now
        ));
        assert_eq!(window.bytes, 0);
        assert!(window.missing.is_empty());
    }
    #[test]
    fn backward_jump_past_threshold_restarts_window_immediately() {
        let now = Instant::now();
        let mut window = Window::default();
        assert!(!window.push(20_000, 100, true, &[1, 2], now));
        assert_eq!(window.pop(now).0.unwrap().sequence, 20_000);
        // Leave a hole at 20_001 by pushing 20_002.
        assert!(!window.push(20_002, 200, true, &[3, 4], now));
        assert_eq!(window.missing.len(), 1);
        // Exactly 10,000 packets behind `next` (20_001): still treated as old/duplicate.
        assert!(!window.push(10_001, 50, true, &[9], now));
        assert_eq!(window.missing.len(), 1);
        assert_eq!(window.bytes, 2);
        // 10,001 packets behind `next` (20_001): sequence restart resets buffered state and yields the packet.
        assert!(window.push(10_000, 300, true, &[5, 6, 7], now));
        assert!(window.missing.is_empty());
        assert_eq!(window.bytes, 3);
        let (packet, lost) = window.pop(now);
        assert!(!lost);
        assert_eq!(packet.unwrap().sequence, 10_000);
        assert!(!window.push(10_001, 400, true, &[8], now));
        assert_eq!(window.pop(now).0.unwrap().sequence, 10_001);

        // Wraparound boundary: `next = 5_000`, `60_536` is 10_000 behind (duplicate), `60_535` is 10_001 (restart).
        let mut wrapped = Window::default();
        assert!(!wrapped.push(4_999, 1, true, &[1], now));
        wrapped.pop(now);
        assert!(!wrapped.push(60_536, 2, true, &[2], now));
        assert!(wrapped.pop(now).0.is_none());
        assert!(wrapped.push(60_535, 3, true, &[3], now));
        assert_eq!(wrapped.pop(now).0.unwrap().sequence, 60_535);

        // Exactly half-space backward (`distance == 32_768`, `behind == 32_768`): also restarts.
        let mut half = Window::default();
        assert!(!half.push(100, 1, true, &[1], now));
        half.pop(now); // next = 101
        let target = 101u16.wrapping_add(32_768);
        assert!(half.push(target, 2, true, &[2], now));
        assert_eq!(half.pop(now).0.unwrap().sequence, target);
    }
}
