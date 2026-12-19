//! Delay-based pacing of bulk bytes to one viewer (sans-IO, times in ms).
//!
//! The viewer acknowledges every byte it receives (`GOT {n}`, cumulative). From the acks the
//! pacer estimates the delivery rate and the round trip, and allows bulk bytes (asset chunks,
//! pieces of large frames) only while the bytes in flight are under
//! `max(MIN_CAP, 2 × rate × min_rtt)`: about one bandwidth-delay product of headroom, so a
//! small frame written now waits behind at most ~one round trip of bulk, at any link speed.
//! Control messages and small frames are never held; they count as in flight like any byte.
//!
//! - Startup: the cap starts at `MIN_CAP`; each round trip of acks raises the measured rate,
//!   and with it the cap (about doubling per round trip, like TCP slow start).
//! - A link that slows down: a lower rate sample pulls the estimate halfway down at once.
//!   Samples taken while nothing bulk was waiting (the viewer was idle, not the link slow)
//!   may raise the estimate but never lower it.

use std::collections::VecDeque;

/// Smallest cap on bulk bytes in flight.
pub const MIN_CAP: u64 = 16 * 1024;
/// Window over which the delivery rate is measured (at least this, at least one round trip).
const RATE_WINDOW_MS: f64 = 100.0;
/// How long a round-trip sample counts for the minimum.
const RTT_WINDOW_MS: f64 = 10_000.0;

#[derive(Debug, Default, Clone)]
pub struct Pacer {
    /// Bytes written / acknowledged on this connection.
    sent: u64,
    got: u64,
    /// `(cumulative bytes after a write, when, bytes in flight ahead of it)`, oldest first,
    /// until acknowledged.
    writes: VecDeque<(u64, f64, u64, u64)>,
    /// `(when, cumulative acknowledged)`, for rate samples.
    acks: VecDeque<(f64, u64)>,
    /// `(when, round trip, bytes of the write)` samples for the windowed minimum.
    rtts: VecDeque<(f64, f64, u64)>,
    /// Delivery rate estimate, bytes per ms.
    rate: f64,
    /// The viewer acknowledges bytes (a viewer that never does is not paced).
    active: bool,
}

impl Pacer {
    pub fn on_write(&mut self, bytes: usize, now: f64) {
        let ahead = self.in_flight();
        self.sent += bytes as u64;
        self.writes.push_back((self.sent, now, ahead, bytes as u64));
        // Bounded memory: an unpaced viewer never acknowledges.
        if self.writes.len() > 4096 {
            self.writes.pop_front();
        }
    }

    /// The viewer has received `n` bytes in total. `bulk_waiting`: bulk bytes were held by the
    /// cap (the link, not the sender, set the pace).
    pub fn on_got(&mut self, n: u64, now: f64, bulk_waiting: bool) {
        self.active = true;
        if n <= self.got {
            return;
        }
        self.got = n.min(self.sent);
        // Round trip of the newest write now fully acknowledged, less the time the bytes
        // already in flight ahead of it took to drain: the link's own round trip, not the
        // queue the pacer itself allowed (which would inflate the cap, and the queue, further).
        let mut sent = None;
        while let Some(&(end, at, ahead, size)) = self.writes.front() {
            if end > self.got {
                break;
            }
            sent = Some((at, ahead, size));
            self.writes.pop_front();
        }
        // Only a write with nothing in flight ahead of it measures the link's round trip
        // exactly (any other includes the queue the pacer allowed, which would inflate the
        // cap and the queue further). Idle moments and the 1 s pings provide such samples.
        if let Some((at, 0, size)) = sent {
            self.rtts.push_back((now, (now - at).max(1.0), size));
        }
        while self.rtts.len() > 1 && self.rtts.front().is_some_and(|&(t, _, _)| now - t > RTT_WINDOW_MS) {
            self.rtts.pop_front();
        }
        // Delivery rate over the last window.
        self.acks.push_back((now, self.got));
        let window = RATE_WINDOW_MS.max(self.min_rtt());
        while self.acks.len() > 2 && self.acks.get(1).is_some_and(|&(t, _)| now - t >= window) {
            self.acks.pop_front();
        }
        let &(t0, n0) = self.acks.front().expect("pushed above");
        if now - t0 >= window * 0.5 {
            let sample = (self.got - n0) as f64 / (now - t0);
            if sample > self.rate {
                self.rate = sample;
            } else if bulk_waiting {
                self.rate = 0.5 * self.rate + 0.5 * sample;
            }
        }
    }

    /// The link's round trip: the smallest exact sample (pieces are small, see `piece`, so a
    /// sample's own transmission time is a few ms).
    fn min_rtt(&self) -> f64 {
        self.rtts.iter().map(|&(_, r, _)| r).fold(f64::INFINITY, f64::min)
    }

    /// Size of the next bulk piece: about 20 ms of the link, 4-64 KB. Small pieces keep the
    /// wait behind one short, and a piece's own transmission out of the round-trip samples.
    pub fn piece(&self) -> usize {
        ((self.rate * 20.0) as usize).clamp(4 * 1024, 64 * 1024)
    }

    /// Bytes written and not yet acknowledged.
    pub fn in_flight(&self) -> u64 {
        self.sent - self.got
    }

    /// The cap on bytes in flight for bulk writes.
    pub fn cap(&self) -> u64 {
        let rtt = self.min_rtt();
        if !rtt.is_finite() {
            return MIN_CAP;
        }
        ((2.0 * self.rate * rtt) as u64).max(MIN_CAP)
    }

    /// May a bulk write go now?
    pub fn bulk_open(&self) -> bool {
        !self.active || self.in_flight() < self.cap()
    }

    /// Current estimates, for the trace log: (rate bytes/s, min rtt ms, cap, in flight).
    pub fn state(&self) -> (f64, f64, u64, u64) {
        (self.rate * 1000.0, self.min_rtt(), self.cap(), self.in_flight())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A simulated link: `rate` bytes/ms, one-way delay `owd` ms. The sender writes bulk in
    /// 16 KB pieces whenever the pacer allows; returns (final cap, worst queueing delay a small
    /// frame written at a random moment would see, in ms).
    fn simulate(rate: f64, owd: f64, ms: f64) -> (u64, f64, Pacer) {
        let mut p = Pacer::default();
        p.on_got(0, 0.0, false); // the viewer's opening GOT {n: 0}
        let mut now = 0.0;
        let mut link_free_at = 0.0f64; // when the link has finished sending everything written
        let mut arrivals: VecDeque<(f64, u64)> = VecDeque::new(); // (arrives at viewer, cumulative)
        let mut acks: VecDeque<(f64, u64)> = VecDeque::new(); // (ack arrives at server, n)
        let mut worst: f64 = 0.0;
        while now < ms {
            while acks.front().is_some_and(|&(t, _)| t <= now) {
                let (_, n) = acks.pop_front().unwrap();
                p.on_got(n, now, true);
            }
            while arrivals.front().is_some_and(|&(t, _)| t <= now) {
                let (t, n) = arrivals.pop_front().unwrap();
                acks.push_back((t + owd, n));
            }
            if now > 2000.0 {
                // A small frame written now waits for the link to drain what is ahead of it.
                worst = worst.max(link_free_at.max(now) - now);
            }
            if p.bulk_open() {
                let piece = p.piece();
                p.on_write(piece, now);
                link_free_at = link_free_at.max(now) + piece as f64 / rate;
                arrivals.push_back((link_free_at + owd, p.sent));
            } else {
                now += 1.0;
            }
        }
        (p.cap(), worst, p)
    }

    #[test]
    fn a_small_frame_waits_at_most_about_one_round_trip_at_any_rate() {
        // 100 KB/s, 1 MB/s, 10 MB/s, with a 160 ms round trip (India <-> Frankfurt).
        for (kbps, owd) in [(100.0, 80.0), (1000.0, 80.0), (10_000.0, 80.0)] {
            let rate = kbps * 1024.0 / 1000.0; // bytes per ms
            let (cap, worst, p) = simulate(rate, owd, 20_000.0);
            let (est, rtt, _, _) = p.state();
            eprintln!("{kbps} KB/s: cap {} KB, worst wait {worst:.0} ms, rate est {:.0} KB/s, min rtt {rtt:.0} ms", cap / 1024, est / 1024.0);
            // About one round trip (2 x one-way delay), plus one piece.
            assert!(worst <= 2.0 * owd * 1.25 + p.piece() as f64 / rate, "{kbps} KB/s: a small frame waited {worst:.0} ms");
            assert!(est > 0.6 * rate * 1000.0, "{kbps} KB/s: the rate estimate ({:.0}) reaches the link", est / 1024.0);
        }
    }

    #[test]
    fn the_estimate_falls_quickly_when_the_link_slows() {
        let mut p = Pacer::default();
        let mut now = 0.0;
        let mut n = 0u64;
        // 1 MB/s for 2 s, acks every 10 ms.
        for _ in 0..200 {
            now += 10.0;
            p.on_write(10 * 1024, now - 160.0);
            n += 10 * 1024;
            p.on_got(n, now, true);
        }
        let fast = p.state().0;
        // The link drops to 100 KB/s.
        for _ in 0..30 {
            now += 10.0;
            n += 1024;
            p.on_got(n, now, true);
        }
        let slow = p.state().0;
        assert!(slow < fast / 4.0, "fast {fast:.0} B/s, after 300 ms of a slow link {slow:.0} B/s");
    }

    #[test]
    fn an_idle_viewer_does_not_lower_the_estimate_and_an_unpaced_one_is_not_held() {
        let mut p = Pacer::default();
        assert!(p.bulk_open(), "never acknowledged: not paced");
        p.on_write(MIN_CAP as usize, 0.0);
        p.on_got(0, 1.0, false);
        assert!(!p.bulk_open(), "paced from the first GOT");
        p.on_got(MIN_CAP, 160.0, false);
        let r = p.state().0;
        p.on_got(MIN_CAP, 500.0, false);
        assert_eq!(p.state().0, r, "idle: no lower sample");
    }
}
