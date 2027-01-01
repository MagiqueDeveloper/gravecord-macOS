//! The ping of a call, taken where the sound goes: the media server hands every UDP keepalive back. The signaling
//! socket ends at another machine, which can be much further away than the media server, so its heartbeat only counts
//! while no keepalive comes back.
use crate::rtp;
use std::{collections::VecDeque, time::Duration};
use tokio::time::Instant;

/// Without an echo for this long the heartbeats count again: three keepalives.
const SILENT: Duration = Duration::from_secs(15);
/// Pings the path is judged by, 40 seconds of them.
const KEPT: usize = 8;

#[derive(Default)]
pub(crate) struct UdpPing {
    sequence: u32,
    sent: Option<Instant>,
    echoed: Option<Instant>,
    /// The last [`KEPT`] pings.
    recent: VecDeque<Duration>,
}

impl UdpPing {
    /// The next keepalive, sent at `now`.
    pub fn keepalive(&mut self, now: Instant) -> [u8; 8] {
        self.sequence = self.sequence.wrapping_add(1);
        self.sent = Some(now);
        rtp::keepalive(self.sequence)
    }

    /// The milliseconds a keepalive took, for the echo of the last one; an older or a second one says nothing.
    pub fn echo(&mut self, packet: &[u8], now: Instant) -> Option<f64> {
        if !rtp::is_keepalive(packet) || packet[4..] != self.sequence.to_le_bytes() {
            return None;
        }
        let sent = self.sent.take()?;
        self.echoed = Some(now);
        let took = now.saturating_duration_since(sent);
        if self.recent.len() == KEPT {
            self.recent.pop_front();
        }
        self.recent.push_back(took);
        Some(took.as_secs_f64() * 1000.)
    }

    /// The shortest of the last pings: what the way to the server and back takes without a queue on it.
    pub fn path(&self) -> Option<Duration> {
        self.recent.iter().min().copied()
    }

    /// Whether the echoes come, so that a heartbeat's time is not the ping.
    pub fn answers(&self, now: Instant) -> bool {
        self.echoed
            .is_some_and(|at| now.saturating_duration_since(at) < SILENT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_echo_of_the_last_keepalive_is_the_ping() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut ping = UdpPing::default();
        assert!(!ping.answers(at(0)), "the heartbeat counts until an echo came");
        let first = ping.keepalive(at(0));
        assert_eq!(ping.echo(&first, at(42)).map(f64::round), Some(42.));
        assert_eq!(ping.echo(&first, at(43)), None, "a second copy");
        assert!(ping.answers(at(5_000)));
        let second = ping.keepalive(at(5_000));
        let third = ping.keepalive(at(10_000));
        assert_eq!(ping.echo(&second, at(10_010)), None, "a late one");
        assert_eq!(ping.echo(&third[..7], at(10_020)), None);
        assert_eq!(ping.echo(&third, at(10_045)).map(f64::round), Some(45.));
        assert!(!ping.answers(at(10_045) + SILENT));
        assert_eq!(ping.path(), Some(Duration::from_millis(42)));
    }
}
