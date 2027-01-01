//! A relay multiplexes the application's QUIC connections over the same TCP
//! socket. A fast HTTP sender can fill that socket with seconds of data ahead
//! of an unrelated conversation request. Limit the forwarding rule as a whole,
//! independently of the number of browser connections. QUIC still handles
//! congestion control, ACKs and retransmissions.
use iroh::endpoint::{Connection, PathId};
use std::time::{Duration, Instant};

// The normal send window in noq 1.3 is eight 1,250,000 byte stream windows.
const DIRECT_BYTES: u64 = 10_000_000;
const MIN_BYTES: u64 = 16 * 1024;
const QUEUE_MS: u64 = 12;

#[derive(Default)]
pub(super) struct SendWindow {
    next: Option<Instant>,
    relay: Option<(PathId, Budget)>,
}

impl SendWindow {
    pub fn on_io(&mut self, connection: &Connection) {
        let now = Instant::now();
        if self.next.is_some_and(|next| next > now) {
            return;
        }
        let paths = connection.paths();
        let Some(path) = paths.iter().find(|path| path.is_selected()) else {
            return;
        };
        if !path.is_relay() {
            if self.relay.take().is_some() {
                connection.set_send_window(DIRECT_BYTES);
            }
            self.next = Some(now + Duration::from_millis(100));
            return;
        }

        let stats = path.stats();
        let rtt = (stats.rtt.as_millis() as u64).max(1);
        let sent = stats.udp_tx.bytes;
        let id = path.id();
        let previous = self.relay.as_ref().map(|(_, budget)| budget.bytes);
        let budget = match &mut self.relay {
            Some((current, budget)) if id == *current => {
                budget.sample(rtt, sent);
                budget
            }
            slot => &mut slot.insert((id, Budget::new(rtt, sent))).1,
        };
        if previous != Some(budget.bytes) {
            connection.set_send_window(budget.bytes);
        }
        self.next = Some(now + Duration::from_millis(budget.base_ms.clamp(10, 150)));
    }
}

struct Budget {
    base_ms: u64,
    sent: u64,
    bytes: u64,
}

impl Budget {
    fn new(rtt: u64, sent: u64) -> Self {
        Self {
            base_ms: rtt,
            sent,
            bytes: (rtt * 1024).clamp(MIN_BYTES, 256 * 1024),
        }
    }

    fn sample(&mut self, rtt: u64, sent: u64) {
        let transmitted = sent.saturating_sub(self.sent);
        self.sent = sent;
        self.base_ms = self.base_ms.min(rtt);
        let queue = rtt - self.base_ms;
        if queue > 2 * QUEUE_MS {
            // Aim for roughly one extra 12 ms of in-flight data. Keep enough
            // credit for a 4 Mbit/s path even when feedback is a full RTT late.
            let floor = (self.base_ms * 512).clamp(MIN_BYTES, 256 * 1024);
            self.bytes = (self.bytes * (self.base_ms + QUEUE_MS) / rtt).max(floor);
        } else if queue < QUEUE_MS && transmitted >= self.bytes / 2 {
            // A long but uncongested path needs more credit. Idle periods,
            // keepalives and tiny exchanges don't justify raising the limit.
            self.bytes = (self.bytes + self.bytes / 2).min(DIRECT_BYTES);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_path_can_fill_a_fast_link_and_still_drain_after_a_rate_drop() {
        // At 100 ms, 24 Mbit/s needs at least 300 kB in flight. A fixed
        // phone-sized window would limit this path to a fraction of that.
        let mut budget = Budget::new(100, 0);
        let mut sent = 0;
        for _ in 0..5 {
            sent += budget.bytes;
            budget.sample(100, sent);
        }
        assert!(budget.bytes >= 300_000);

        // The same route is now limited to 3 Mbit/s. Spare other requests
        // a second-long queue but keep at least one round trip of data.
        for _ in 0..4 {
            sent += 37_500;
            budget.sample(350, sent);
        }
        for _ in 0..8 {
            sent += 64;
            budget.sample(100, sent);
        }
        assert!((37_500..=75_000).contains(&budget.bytes));
    }
}
