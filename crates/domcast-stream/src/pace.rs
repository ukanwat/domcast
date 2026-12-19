//! Delay-based pacing of bulk bytes to one viewer (sans-IO, times in ms).
//!
//! The viewer acknowledges every byte it receives (`GOT {n}`, cumulative). The pacer allows
//! bulk bytes (asset chunks, pieces of large frames) only while the bytes in flight are under a
//! cap, so a small frame written now waits behind at most about one round trip of bulk, at any
//! link speed. Control messages and small frames are never held; they count as in flight like
//! any byte.
//!
//! - **Round trip**: the smallest recent sample from writes that had nothing in flight ahead
//!   of them (the bare link). When there is none, or the last is over 10 s old, bulk waits
//!   once for the bytes in flight to drain, so the next write measures it (as BBR's ProbeRTT);
//!   that is one round trip at join, then about 1% of the time. PING/PONG samples (urgent, but
//!   behind whatever is on the link) count too: they bound it from above and show a queue
//!   building during startup.
//! - **Startup (slow start)**: the cap starts at `MIN_CAP` and grows by every byte acknowledged
//!   while bulk was held by it, so it doubles every round trip, until the round trip inflates
//!   (a queue is building) or the delivery rate stops following the cap. A viewer that joins
//!   into continuous bulk ramps to the link rate in a few round trips.
//! - **Then** the cap holds at `max(2 pieces, 2 × rate × rtt)`. A lower rate sample pulls the rate
//!   estimate halfway down at once; samples taken while nothing bulk was waiting (the viewer
//!   was idle, not the link slow) may raise it but never lower it.

use std::collections::VecDeque;

/// Smallest cap on bulk bytes in flight.
pub const MIN_CAP: u64 = 16 * 1024;
/// Window over which the delivery rate is measured (at least this, at least one round trip).
const RATE_WINDOW_MS: f64 = 100.0;
/// How long a round-trip sample counts for the minimum.
const RTT_WINDOW_MS: f64 = 10_000.0;

#[derive(Debug, Clone)]
pub struct Pacer {
    /// Bytes written / acknowledged on this connection.
    sent: u64,
    got: u64,
    /// `(cumulative bytes after a write, when, bytes in flight ahead of it)`, oldest first,
    /// until acknowledged.
    writes: VecDeque<(u64, f64, u64, u64)>,
    /// `(when, cumulative acknowledged)`, for rate samples.
    acks: VecDeque<(f64, u64)>,
    /// `(when, round trip, bytes of the write)` samples for the windowed minimum (a write's
    /// own transmission time is taken off: see `min_rtt`).
    rtts: VecDeque<(f64, f64, u64)>,
    /// When the last write with nothing ahead of it was acknowledged.
    exact_at: Option<f64>,
    /// Delivery rate estimate, bytes per ms.
    rate: f64,
    /// `(when, delivery rate sample)`: their maximum over about ten round trips is the link's
    /// rate as far as seen (what a write's own transmission time is measured with).
    rate_samples: VecDeque<(f64, f64)>,
    /// The cap while in slow start.
    slow_start: Option<u64>,
    /// The viewer acknowledges bytes (a viewer that never does is not paced).
    active: bool,
    /// The latest time seen.
    now: f64,
}

impl Default for Pacer {
    fn default() -> Self {
        Self { sent: 0, got: 0, writes: VecDeque::new(), acks: VecDeque::new(), rtts: VecDeque::new(), exact_at: None, rate: 0.0, rate_samples: VecDeque::new(), slow_start: Some(MIN_CAP), active: false, now: 0.0 }
    }
}

impl Pacer {
    /// Bytes written on this connection so far.
    pub fn written(&self) -> u64 {
        self.sent
    }

    pub fn on_write(&mut self, bytes: usize, now: f64) {
        let ahead = self.in_flight();
        self.sent += bytes as u64;
        self.writes.push_back((self.sent, now, ahead, bytes as u64));
        // Bounded memory: an unpaced viewer never acknowledges.
        if self.writes.len() > 4096 {
            self.writes.pop_front();
        }
    }

    /// A round-trip sample from PING/PONG (ms).
    pub fn on_rtt(&mut self, rtt: f64, now: f64) {
        self.rtt_sample(rtt.max(1.0), 0, now);
    }

    fn rtt_sample(&mut self, rtt: f64, size: u64, now: f64) {
        let min = self.min_rtt();
        self.rtts.push_back((now, rtt, size));
        // The path's round trip is the minimum over the window, never one sample: an expired
        // sample goes only if the window's others agree with a jump. A round trip more than
        // twice the old one needs samples at least a second apart (a later ProbeRTT); the
        // samples one stall inflates (the write it caught, a ping) land together, and a stall
        // never becomes the round trip (A15: an 11 s sample would have made the cap 14 MB).
        let link = self.link_rate();
        let fix = |&(_, r, size): &(f64, f64, u64)| corrected(r, size, link);
        while self.rtts.len() > 1 && self.rtts.front().is_some_and(|&(t, _, _)| now - t > RTT_WINDOW_MS) {
            let old = fix(&self.rtts[0]);
            let rest: Vec<(f64, f64)> = self.rtts.iter().skip(1).map(|x| (x.0, fix(x))).collect();
            let rest_min = rest.iter().map(|x| x.1).fold(f64::INFINITY, f64::min);
            if rest_min > 2.0 * old {
                let (first, last) = rest.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(x.0), b.max(x.0)));
                if last - first < 1000.0 {
                    break;
                }
            }
            self.rtts.pop_front();
        }
        // A queue is building: slow start ends.
        if self.slow_start.is_some() && min.is_finite() && rtt > 1.5 * min && rtt - min > 20.0 {
            self.end_slow_start();
        }
    }

    fn end_slow_start(&mut self) {
        self.slow_start = None;
    }

    /// The viewer has received `n` bytes in total. `bulk_waiting`: bulk bytes were held by the
    /// cap (the link, not the sender, set the pace).
    pub fn on_got(&mut self, n: u64, now: f64, bulk_waiting: bool) {
        self.active = true;
        if n <= self.got {
            return;
        }
        let acked = n.min(self.sent) - self.got;
        self.got = n.min(self.sent);
        // Only a write with nothing in flight ahead of it measures the link's round trip
        // exactly (any other includes the queue the pacer allowed).
        let mut exact = None;
        let mut newest = None;
        while let Some(&(end, at, ahead, size)) = self.writes.front() {
            if end > self.got {
                break;
            }
            exact = (ahead == 0).then_some((at, size));
            newest = Some((at, size));
            self.writes.pop_front();
        }
        // Startup ends when a write's round trip shows a queue building (its own transmission
        // and the viewer's ack batching are allowed for).
        if let (Some(_), Some((at, size))) = (self.slow_start, newest) {
            let min = self.min_rtt();
            let link = self.link_rate();
            let own = if link > 0.0 { size as f64 / link } else { 0.0 };
            if min.is_finite() && now - at - own > 1.25 * min + 25.0 {
                self.end_slow_start();
            }
        }
        if let Some((at, size)) = exact {
            self.rtt_sample((now - at).max(1.0), size, now);
            self.exact_at = Some(now);
        }
        self.now = now;
        // Delivery rate over the last window.
        self.acks.push_back((now, self.got));
        let rtt = self.min_rtt();
        let window = if rtt.is_finite() { RATE_WINDOW_MS.max(rtt) } else { RATE_WINDOW_MS };
        while self.acks.len() > 2 && self.acks.get(1).is_some_and(|&(t, _)| now - t >= window) {
            self.acks.pop_front();
        }
        let &(t0, n0) = self.acks.front().expect("pushed above");
        if now - t0 >= window * 0.5 {
            let sample = (self.got - n0) as f64 / (now - t0);
            self.rate_samples.push_back((now, sample));
            let keep = if rtt.is_finite() { (10.0 * rtt).max(1000.0) } else { RTT_WINDOW_MS };
            while self.rate_samples.len() > 1 && self.rate_samples.front().is_some_and(|&(t, _)| now - t > keep) {
                self.rate_samples.pop_front();
            }
            if sample > self.rate {
                self.rate = sample;
            } else if bulk_waiting {
                self.rate = 0.5 * self.rate + 0.5 * sample;
            }
        }
        if let Some(cap) = self.slow_start {
            // Grow only when the cap, not the sender, limited the bytes in flight.
            let cap = if bulk_waiting { cap + acked } else { cap };
            self.slow_start = Some(cap);
            // The delivery rate stopped following the cap (it went past ~2 BDP of the link).
            if rtt.is_finite() && self.rate > 0.0 && cap as f64 > 4.0 * self.rate * rtt {
                self.end_slow_start();
            }
        }
    }

    /// The link's rate as far as seen: the highest recent delivery sample (the smoothed
    /// estimate is held down by the cap itself while the cap is what limits delivery).
    fn link_rate(&self) -> f64 {
        self.rate_samples.iter().map(|&(_, r)| r).fold(self.rate, f64::max)
    }

    /// The link's round trip: the smallest recent sample, less the write's own transmission
    /// at the link's rate. The correction never takes more than half a sample: with a rate
    /// seen below the link's it would overshoot, and a round trip estimated near zero holds
    /// the cap at its floor, which keeps the rate seen low (A13: 1 ms on a 90 ms link, 8 KB
    /// in flight, ~40 KB/s for 30 s).
    fn min_rtt(&self) -> f64 {
        let link = self.link_rate();
        self.rtts.iter().map(|&(_, r, size)| corrected(r, size, link)).fold(f64::INFINITY, f64::min)
    }

    /// Size of the next bulk piece: about 20 ms of the link, 4-64 KB. Small pieces keep the
    /// wait behind one short.
    pub fn piece(&self) -> usize {
        ((self.rate * 20.0) as usize).clamp(4 * 1024, 64 * 1024)
    }

    /// Bytes written and not yet acknowledged.
    pub fn in_flight(&self) -> u64 {
        self.sent - self.got
    }

    /// The cap on bytes in flight for bulk writes.
    pub fn cap(&self) -> u64 {
        if let Some(cap) = self.slow_start {
            return cap;
        }
        let rtt = self.min_rtt();
        if !rtt.is_finite() {
            return MIN_CAP;
        }
        // Two bandwidth-delay products: room to find a faster link (the rate estimate rises
        // with what it delivers), and the queue stays under about one round trip.
        ((2.0 * self.rate * rtt) as u64).max(2 * self.piece() as u64).max(MIN_CAP)
    }

    /// May a bulk write go now? Not while the link's round trip needs measuring and bytes
    /// are still in flight.
    pub fn bulk_open(&self) -> bool {
        if !self.active {
            return true;
        }
        let probe = self.exact_at.is_none_or(|t| self.now - t > RTT_WINDOW_MS);
        if probe && self.in_flight() > 0 {
            return false;
        }
        self.in_flight() < self.cap()
    }

    /// Current estimates, for the trace log: (rate bytes/s, min rtt ms, cap, in flight).
    pub fn state(&self) -> (f64, f64, u64, u64) {
        (self.rate * 1000.0, self.min_rtt(), self.cap(), self.in_flight())
    }
}

/// A round-trip sample less its write's own transmission at the link's rate (at most half).
fn corrected(r: f64, size: u64, link: f64) -> f64 {
    if link > 0.0 { (r - size as f64 / link).max(0.5 * r).max(1.0) } else { r }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A simulated link: `rate` bytes/ms, one-way delay `owd` ms. The viewer joins mid-burst:
    /// 32 KB of frames (never held) go first, then bulk whenever the pacer allows. PING/PONG
    /// every second from the join (the ping waits behind what is on the link). Returns the
    /// pacer, the worst queueing delay a small frame written after `settle` ms would see, and
    /// the bytes delivered in each 100 ms.
    fn simulate(rate: f64, owd: f64, ms: f64, settle: f64) -> (Pacer, f64, Vec<u64>) {
        simulate_with(rate, owd, ms, settle, false, None).0
    }

    /// `batched`: the viewer acknowledges as the player does, every 16 KB or 20 ms after the
    /// first unacknowledged byte.
    /// `stall`: `(from, ms)`, the link delivers nothing either way meanwhile (what arrives in
    /// it arrives at its end). Also returns the largest cap seen after the stall.
    fn simulate_with(rate: f64, owd: f64, ms: f64, settle: f64, batched: bool, stall: Option<(f64, f64)>) -> ((Pacer, f64, Vec<u64>), u64) {
        let held = |t: f64| match stall {
            Some((s, d)) if t >= s && t < s + d => s + d,
            _ => t,
        };
        let mut cap_after = 0u64;
        let mut p = Pacer::default();
        let mut unacked_since: Option<f64> = None;
        let mut acked_n = 0u64;
        let mut got_n = 0u64;
        p.on_got(0, 0.0, false); // the viewer's opening GOT {n: 0}
        let mut now = 0.0;
        let mut link_free_at = 0.0f64; // when the link has finished sending everything written
        let mut arrivals: VecDeque<(f64, u64)> = VecDeque::new(); // (arrives at viewer, cumulative)
        let mut acks: VecDeque<(f64, u64)> = VecDeque::new(); // (ack arrives at server, n)
        let mut pongs: VecDeque<(f64, f64)> = VecDeque::new(); // (pong arrives, ping sent)
        let mut next_ping = 0.0;
        let mut worst: f64 = 0.0;
        let mut delivered = vec![0u64; (ms / 100.0) as usize + 1];
        let mut last_n = 0;
        for _ in 0..4 {
            p.on_write(8 * 1024, now);
            link_free_at = link_free_at.max(now) + 8192.0 / rate;
            arrivals.push_back((link_free_at + owd, p.sent));
        }
        while now < ms {
            if stall.is_some_and(|(s, d)| now > s + d) {
                cap_after = cap_after.max(p.cap());
            }
            while acks.front().is_some_and(|&(t, _)| t <= now) {
                let (_, n) = acks.pop_front().unwrap();
                p.on_got(n, now, true);
            }
            while arrivals.front().is_some_and(|&(t, _)| t <= now) {
                let (t, n) = arrivals.pop_front().unwrap();
                delivered[(t / 100.0) as usize] += n - last_n;
                last_n = n;
                if batched {
                    got_n = n;
                    unacked_since.get_or_insert(t);
                    if got_n - acked_n >= 16 * 1024 {
                        acks.push_back((held(t + owd), got_n));
                        acked_n = got_n;
                        unacked_since = None;
                    }
                } else {
                    acks.push_back((t + owd, n));
                }
            }
            if let Some(since) = unacked_since.filter(|&s| now >= s + 20.0) {
                acks.push_back((held(since + 20.0 + owd), got_n));
                acked_n = got_n;
                unacked_since = None;
            }
            while pongs.front().is_some_and(|&(t, _)| t <= now) {
                let (t, sent) = pongs.pop_front().unwrap();
                p.on_rtt(t - sent, now);
            }
            if now >= next_ping {
                pongs.push_back((held(link_free_at.max(now) + 2.0 * owd), now));
                next_ping += 1000.0;
            }
            if now > settle {
                // A small frame written now waits for the link to drain what is ahead of it.
                worst = worst.max(link_free_at.max(now) - now);
            }
            if p.bulk_open() {
                let piece = p.piece();
                p.on_write(piece, now);
                link_free_at = link_free_at.max(now) + piece as f64 / rate;
                arrivals.push_back((held(link_free_at + owd), p.sent));
            } else {
                now += 1.0;
            }
        }
        ((p, worst, delivered), cap_after)
    }

    #[test]
    fn a_viewer_joining_mid_burst_ramps_to_the_link_rate_and_small_frames_wait_little() {
        // (KB/s, one-way ms): a fast and a slow link, US <-> Frankfurt and India <-> Frankfurt.
        for (kbps, owd) in [(10_000.0, 45.0), (10_000.0, 80.0), (100.0, 45.0), (100.0, 80.0)] {
            let rate = kbps * 1024.0 / 1000.0; // bytes per ms
            // Slow start doubles per round trip from 16 KB: it fills the bandwidth-delay
            // product in log2(BDP / 16 KB) round trips. Allowed: that plus 2, plus the one
            // round trip the join's RTT probe takes (the frames ahead drain first).
            let rtt_ms = 2.0 * owd;
            let bdp = rate * rtt_ms;
            let gate = ((bdp / MIN_CAP as f64).log2().max(0.0) + 3.0) * rtt_ms;
            // Small frames: from one round trip later, once the queue slow start overshot by
            // has drained (with the round trip measured as the link's, not under it, slow start
            // runs to the link and the overshoot is real).
            let (p, worst, delivered) = simulate(rate, owd, 8000.0, gate + rtt_ms);
            // From the gate on, every round trip carries at least 80% of the link (ack-clocked
            // sending is bursty within one).
            let from = (gate / 100.0).ceil() as usize;
            let per = (rtt_ms / 100.0).ceil() as usize;
            let low = (from..delivered.len() - per).map(|i| delivered[i..i + per].iter().sum::<u64>() as f64 / (rate * 100.0 * per as f64)).fold(f64::INFINITY, f64::min);
            let first = delivered.iter().position(|&d| d as f64 >= 0.8 * rate * 100.0).map(|i| (i + 1) * 100);
            let (est, rtt, cap, _) = p.state();
            eprintln!("{kbps} KB/s, rtt {rtt_ms}: 80% of the link first at {first:?} ms (gate {gate:.0} ms), lowest after the gate {:.0}%, worst wait after the gate {worst:.0} ms, cap {} KB, rate est {:.0} KB/s, rtt est {rtt:.0}", low * 100.0, cap / 1024, est / 1024.0);
            assert!(low >= 0.8, "{kbps} KB/s: {:.0}% of the link after the gate", low * 100.0);
            // Within 1.5 round trips, plus the piece on the wire.
            assert!(worst <= 1.5 * 2.0 * owd + p.piece() as f64 / rate, "{kbps} KB/s: a small frame waited {worst:.0} ms");
        }
    }

    /// A13: a viewer joining FRA -> US East (90 ms) into 400 KB of stylesheets stayed at an
    /// 8 KB cap and ~40 KB/s for 30 s: round-trip samples, corrected for a write's own
    /// transmission with a low rate estimate, fell to 1 ms. With the player's batched acks,
    /// the join reaches the link within a few round trips and the round trip stays the link's.
    #[test]
    fn a_join_with_batched_acks_reaches_the_link_and_keeps_its_round_trip() {
        for (kbps, owd) in [(10_000.0, 45.0), (2_000.0, 45.0), (10_000.0, 80.0), (100.0, 45.0)] {
            let rate = kbps * 1024.0 / 1000.0;
            let rtt_ms = 2.0 * owd;
            // log2(BDP / 16 KB) round trips of doubling, the join's probe, one for the ack
            // batching, and two of slack.
            let gate = (((rate * rtt_ms) / MIN_CAP as f64).log2().max(0.0) + 5.0) * rtt_ms;
            let ((p, _, delivered), _) = simulate_with(rate, owd, 6000.0, gate, true, None);
            let (est, rtt, cap, _) = p.state();
            let from = (gate / 100.0).ceil() as usize;
            let per = (rtt_ms / 100.0).ceil() as usize;
            let low = (from..delivered.len() - per).map(|i| delivered[i..i + per].iter().sum::<u64>() as f64 / (rate * 100.0 * per as f64)).fold(f64::INFINITY, f64::min);
            eprintln!("{kbps} KB/s, rtt {rtt_ms}: lowest after {gate:.0} ms {:.0}%, cap {} KB, rate est {:.0} KB/s, rtt est {rtt:.0}", low * 100.0, cap / 1024, est / 1024.0);
            assert!(low >= 0.7, "{kbps} KB/s: {:.0}% of the link after {gate:.0} ms", low * 100.0);
            assert!(rtt >= 0.5 * rtt_ms, "{kbps} KB/s: round trip estimate {rtt:.0} ms on a {rtt_ms} ms link");
            assert!(cap >= MIN_CAP);
        }
    }

    /// A15: the link (the proxy) delivered nothing either way for ~11 s. The write it caught
    /// had nothing ahead of it: one "exact" 11 s round-trip sample (and a ping as late). The
    /// path's round trip is the windowed minimum: the stall never becomes it, so the cap
    /// stays about two bandwidth-delay products.
    #[test]
    fn a_stall_never_becomes_the_round_trip() {
        for (kbps, owd) in [(1_000.0, 45.0), (10_000.0, 45.0)] {
            let rate = kbps * 1024.0 / 1000.0;
            let rtt_ms = 2.0 * owd;
            // The stall starts past the 10 s window, so the old samples have expired by its end.
            let ((p, _, delivered), cap_after) = simulate_with(rate, owd, 30_000.0, 0.0, true, Some((12_000.0, 11_000.0)));
            let (est, rtt, cap, _) = p.state();
            let bdp = rate * rtt_ms;
            eprintln!("{kbps} KB/s: after the stall cap at most {} KB (2 BDP {} KB), now cap {} KB, rtt est {rtt:.0}, rate est {:.0} KB/s", cap_after / 1024, (2.0 * bdp) as u64 / 1024, cap / 1024, est / 1024.0);
            assert!((cap_after as f64) < 3.0 * bdp + MIN_CAP as f64, "{kbps} KB/s: cap {} KB after the stall", cap_after / 1024);
            assert!(rtt < 2.0 * rtt_ms, "{kbps} KB/s: round trip {rtt:.0} ms");
            // And it carries the link again after it.
            let after = (25_000 / 100)..(29_000 / 100);
            let mean = delivered[after.clone()].iter().sum::<u64>() as f64 / (after.len() as f64 * rate * 100.0);
            assert!(mean > 0.8, "{kbps} KB/s: {:.0}% of the link after the stall", mean * 100.0);
        }
    }

    #[test]
    fn a_small_frame_waits_at_most_about_one_round_trip_at_any_rate() {
        // 100 KB/s, 1 MB/s, 10 MB/s, with a 160 ms round trip (India <-> Frankfurt).
        for (kbps, owd) in [(100.0, 80.0), (1000.0, 80.0), (10_000.0, 80.0)] {
            let rate = kbps * 1024.0 / 1000.0; // bytes per ms
            let (p, worst, _) = simulate(rate, owd, 20_000.0, 2000.0);
            let (est, rtt, cap, _) = p.state();
            eprintln!("{kbps} KB/s: cap {} KB, worst wait {worst:.0} ms, rate est {:.0} KB/s, min rtt {rtt:.0} ms", cap / 1024, est / 1024.0);
            // Within 1.5 round trips (2 x one-way delay), plus the piece on the wire.
            assert!(worst <= 1.5 * 2.0 * owd + p.piece() as f64 / rate, "{kbps} KB/s: a small frame waited {worst:.0} ms");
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
