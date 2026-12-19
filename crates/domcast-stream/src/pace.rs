//! Pacing of bulk bytes to one viewer, as BBR does it (sans-IO, times in ms).
//!
//! The viewer acknowledges every byte it receives (`GOT {n}`, cumulative). The pacer allows
//! bulk bytes (asset chunks, pieces of large frames) only while the bytes in flight are under a
//! cap, so a small frame written now waits behind at most about one round trip of bulk, at any
//! link speed. Control messages and small frames are never held; they count as in flight like
//! any byte.
//!
//! - **Bottleneck rate**: every acknowledgement gives a delivery-rate sample (bytes delivered
//!   while the newest acknowledged write was in flight, over that interval). The estimate is
//!   the MAXIMUM sample over the last ten round trips of busy time. A sample taken while the
//!   sender was application-limited (it ran out of bulk with room under the cap, so the link
//!   was not full) may raise the estimate but never lower it, and idle time does not age the
//!   window. Real congestion shows as a lower maximum over a whole window, never as one sample.
//! - **Round trip**: the smallest recent sample from writes that had nothing in flight ahead
//!   of them (the bare link). When there is none, or the last is over 10 s old, bulk waits
//!   once for the bytes in flight to drain, so the next write measures it (as BBR's ProbeRTT);
//!   that is one round trip at join, then about 1% of the time. PING/PONG samples (urgent, but
//!   behind whatever is on the link) count too.
//! - **Startup** (a new connection, as BBR's): the cap is 2.885 (2/ln 2) × rate × round trip,
//!   until the rate estimate stops growing (less than 25% in two rounds without running out
//!   of bulk): the link is full. Each round delivers the cap over the loaded round trip, so the
//!   estimate grows 2.885 × bare / loaded round trip per round. With the former 2 × on a path
//!   whose loaded round trip is about twice the bare one, each round delivered about what the
//!   last one did: a new viewer stayed at 9-90 KB/s for seconds.
//! - **Then the cap** = 1.25 × rate × round trip (at least `MIN_CAP` and two pieces); one × for
//!   the first round trip after the pipe ran empty, so a restart never writes a round trip of
//!   queue. Bulk in flight cannot be recalled: a frame written behind it (a new page's
//!   keyframe) waits for it. So the cap is what keeps the link busy (one bandwidth-delay
//!   product), with a quarter more to find a faster link: the estimate climbs 25% per round
//!   trip after a slow spell, and about a quarter of a round trip of bulk sits in a queue (2 ×
//!   queued a whole round trip; a cap with BBR's ack-aggregation term measured about one BDP
//!   of it on the Daytona preview path and queued as much: 220 KB ahead of new keyframes).

//! - **A standing queue** ends the maximum: when every write acknowledged over a round trip took
//!   more than twice the bare round trip, the link carries less than the estimate (the cap alone
//!   queues a quarter of one), and what it delivers now is its rate, whoever limits the sender.
//!   The estimate becomes that at once. Waiting for the window (ten loaded round trips) left
//!   160 KB in flight on a link that had dropped to 40 KB/s: 4 s of queue ahead of live sound.
//!   Silence says the same sooner: while no acknowledgement at all has come for a round trip
//!   after one was due, only `MIN_CAP` of bulk may be in flight (a cap measured before a stall
//!   would fill it with a round trip or more of what then arrives late).
//!   After a deep cut the link is searched for again as in startup, from the first round
//!   without a queue, up to the rate it had. A search that finds nothing is tried again
//!   later, each time after twice as long.

use std::collections::VecDeque;

/// Smallest cap on bulk bytes in flight.
pub const MIN_CAP: u64 = 16 * 1024;
/// How long a round-trip sample counts for the minimum.
const RTT_WINDOW_MS: f64 = 10_000.0;
/// The rate window: this many round trips of busy time (at least `MIN_BW_WINDOW_MS`).
const BW_WINDOW_RTTS: f64 = 10.0;
const MIN_BW_WINDOW_MS: f64 = 1000.0;
/// Cap gain over the bandwidth-delay product, after startup.
const CAP_GAIN: f64 = 1.25;
/// Startup's gain (BBR's 2/ln 2): the cap it allows over the estimate while it doubles.
const STARTUP_GAIN: f64 = 2.885;
/// Startup ends after this many rounds in which the estimate grew less than `FULL_BW_GROWTH`
/// (BBR waits three; each extra round adds most of a round trip of queue to drain).
const FULL_BW_ROUNDS: u32 = 2;
const FULL_BW_GROWTH: f64 = 1.25;
/// A write that took this many bare round trips waited in a queue (startup's own gain queues up
/// to three), plus the viewer's ack batching and timer slack.
const QUEUED_RTTS: f64 = 2.0;
const QUEUED_RTTS_STARTUP: f64 = 4.0;
const ACK_SLACK_MS: f64 = 40.0;
/// A cut below this fraction of the estimate is a slowed link: its old rate is searched for.
const DEEP_CUT: f64 = 0.5;
/// The first wait between two searches for it.
const SEARCH_WAIT_MS: f64 = 1000.0;

#[derive(Debug, Clone, Copy)]
struct Write {
    /// Cumulative bytes written through this write.
    end: u64,
    at: f64,
    /// Bytes in flight ahead of it.
    ahead: u64,
    size: u64,
    /// `got`, when it was last advanced, and the send time of the newest acknowledged write,
    /// all as of this write (BBR's delivered, delivered_time, first_sent_time).
    delivered: u64,
    delivered_at: f64,
    first_sent_at: f64,
    /// Written behind a bubble the sender left (application-limited).
    app_limited: bool,
}

#[derive(Debug, Clone)]
pub struct Pacer {
    /// Bytes written / acknowledged on this connection.
    sent: u64,
    got: u64,
    /// Writes not acknowledged yet, oldest first.
    writes: VecDeque<Write>,
    /// `(when, round trip, bytes of the write)` samples for the windowed minimum (a write's
    /// own transmission time is taken off: see `min_rtt`).
    rtts: VecDeque<(f64, f64, u64)>,
    /// When the last write with nothing ahead of it was acknowledged.
    exact_at: Option<f64>,
    /// When `got` last advanced, and the send time of the newest acknowledged write.
    delivered_at: f64,
    first_sent_at: f64,
    /// The sender ran out of bulk under the cap: writes go out app-limited until the bytes
    /// written by then are acknowledged.
    app_limited_until: Option<u64>,
    /// Busy time (ms): advances only with non-app-limited acknowledgements, at most a round
    /// trip per acknowledgement, so idle gaps and stalls never age the rate window.
    busy: f64,
    /// `(busy time, delivery rate)` samples the estimate is the maximum of.
    bw: VecDeque<(f64, f64)>,
    /// Writing restarted into a pipe the sender left empty (idle, or the round-trip probe):
    /// until this write is acknowledged, the cap is one
    /// bandwidth-delay product (the whole cap at once would queue a round trip ahead of the
    /// next small frame; after it, acks clock the rest out).
    restart: Option<u64>,
    /// When the current round-trip probe began holding bulk.
    probe_from: Option<f64>,
    /// The viewer acknowledges bytes (a viewer that never does is not paced).
    active: bool,
    /// Startup: until the rate estimate stops growing.
    startup: bool,
    /// The current round ends when the bytes written by its start are acknowledged.
    round_end: u64,
    /// The estimate at the last growth of at least `FULL_BW_GROWTH`, and rounds since.
    full_bw: f64,
    full_bw_rounds: u32,
    /// Since when every acknowledged write waited in a queue.
    queued_since: Option<f64>,
    /// The estimate before a deep cut, until it is found again (0: none).
    lost_bw: f64,
    /// When it may next be searched for, and the wait after a search that finds nothing.
    search_at: f64,
    search_wait: f64,
    /// The latest time seen.
    now: f64,
}

impl Default for Pacer {
    fn default() -> Self {
        Self {
            sent: 0,
            got: 0,
            writes: VecDeque::new(),
            rtts: VecDeque::new(),
            exact_at: None,
            delivered_at: 0.0,
            first_sent_at: 0.0,
            app_limited_until: None,
            busy: 0.0,
            bw: VecDeque::new(),
            restart: None,
            probe_from: None,
            active: false,
            startup: true,
            round_end: 0,
            full_bw: 0.0,
            full_bw_rounds: 0,
            queued_since: None,
            lost_bw: 0.0,
            search_at: 0.0,
            search_wait: SEARCH_WAIT_MS,
            now: 0.0,
        }
    }
}

impl Pacer {
    /// Bytes written on this connection so far.
    pub fn written(&self) -> u64 {
        self.sent
    }

    pub fn on_write(&mut self, bytes: usize, now: f64) {
        self.end_probe(now);
        let ahead = self.in_flight();
        if ahead == 0 {
            // Restarting from idle: the next sample's interval starts now, not at the last ack.
            self.delivered_at = now;
            self.first_sent_at = now;
        }
        self.sent += bytes as u64;
        if ahead == 0 && self.app_limited_until.is_some() {
            self.restart = Some(self.sent);
            // After idle nothing is known of the spell: search at once, as a new connection.
            if self.lost_bw > 0.0 {
                self.startup = true;
                self.full_bw = 0.0;
                self.full_bw_rounds = 0;
                self.round_end = self.sent;
                self.search_wait = SEARCH_WAIT_MS;
            }
        }
        let w = Write {
            end: self.sent,
            at: now,
            ahead,
            size: bytes as u64,
            delivered: self.got,
            delivered_at: self.delivered_at,
            first_sent_at: self.first_sent_at,
            app_limited: self.app_limited_until.is_some(),
        };
        self.writes.push_back(w);
        // Bounded memory: an unpaced viewer never acknowledges.
        if self.writes.len() > 4096 {
            self.writes.pop_front();
        }
    }

    /// The sender has nothing bulk to write although the cap has room (or it holds bulk back
    /// to measure the round trip): the link is not full, so what is written until the bytes
    /// in flight now are acknowledged measures the sender, not the link.
    pub fn on_idle(&mut self) {
        self.app_limited_until = Some(self.sent);
    }

    /// A round-trip sample from PING/PONG (ms).
    pub fn on_rtt(&mut self, rtt: f64, now: f64) {
        self.rtt_sample(rtt.max(1.0), 0, now);
    }

    fn rtt_sample(&mut self, rtt: f64, size: u64, now: f64) {
        self.rtts.push_back((now, rtt, size));
        // The path's round trip is the minimum over the window, never one sample: an expired
        // sample goes only if the window's others agree with a jump. A round trip more than
        // twice the old one needs samples at least a second apart (a later ProbeRTT); the
        // samples one stall inflates (the write it caught, a ping) land together, and a stall
        // never becomes the round trip (A15: an 11 s sample would have made the cap 14 MB).
        let link = self.btl_bw();
        let fix = |&(_, r, size): &(f64, f64, u64)| corrected(r, size, link);
        while self.rtts.len() > 1 && self.rtts.front().is_some_and(|&(t, _, _)| now - t > RTT_WINDOW_MS) {
            let old = fix(&self.rtts[0]);
            let rest: Vec<(f64, f64)> = self.rtts.iter().skip(1).map(|x| (x.0, fix(x))).collect();
            let rest_min = rest.iter().map(|x| x.1).fold(f64::INFINITY, f64::min);
            // Pings only bound it from above: a ping waits behind whatever is on the link (a
            // stall's last ping reads high), so the old minimum stays until a write measures.
            if !self.rtts.iter().skip(1).any(|&(_, _, size)| size > 0) {
                break;
            }
            if rest_min > 2.0 * old {
                let (first, last) = rest.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(x.0), b.max(x.0)));
                if last - first < 1000.0 {
                    break;
                }
            }
            self.rtts.pop_front();
        }
    }

    /// The time now: a silence since the last write or acknowledgement counts.
    pub fn at(&mut self, now: f64) {
        self.now = self.now.max(now);
    }

    /// An acknowledgement was due a round trip ago, and none has come. (A queue draining is not
    /// silence: its acknowledgements come at the link's pace.)
    fn silent(&self) -> bool {
        let bare = self.min_rtt();
        bare.is_finite() && self.writes.front().is_some_and(|w| self.now - self.delivered_at.max(w.at + bare) > bare + ACK_SLACK_MS)
    }

    /// The viewer has received `n` bytes in total.
    pub fn on_got(&mut self, n: u64, now: f64) {
        self.active = true;
        self.now = self.now.max(now);
        if n <= self.got {
            return;
        }
        self.got = n.min(self.sent);
        // Only a write with nothing in flight ahead of it measures the link's round trip
        // exactly (any other includes the queue the pacer allowed).
        let mut exact = None;
        let mut newest = None;
        while let Some(&w) = self.writes.front() {
            if w.end > self.got {
                break;
            }
            if w.ahead == 0 {
                exact = Some(w);
            }
            newest = Some(w);
            self.writes.pop_front();
        }
        if let Some(w) = exact {
            self.rtt_sample((now - w.at).max(1.0), w.size, now);
            self.exact_at = Some(now);
        }
        self.end_probe(now);
        if self.restart.is_some_and(|r| self.got >= r) {
            self.restart = None;
        }
        if self.app_limited_until.is_some_and(|u| self.got > u) {
            self.app_limited_until = None;
        }
        let window = self.bw_window();
        if let Some(w) = newest {
            // A silence (a stall: no acks at all) counts as one round trip, so a stall alone
            // never empties the window; a slow link (slow acks) ages it at its pace.
            if !w.app_limited {
                let rtt = self.min_rtt();
                let dt = now - self.delivered_at;
                self.busy += if rtt.is_finite() { dt.min(rtt) } else { dt };
            }
            // Delivery rate while `w` was in flight: from its send (the acknowledgement clock
            // then) to now, and never faster than the writes went out (ack compression).
            let interval = (now - w.delivered_at).max(w.at - w.first_sent_at);
            let rtt = self.min_rtt();
            if interval > 0.0 && (!rtt.is_finite() || interval >= rtt) {
                let sample = (self.got - w.delivered) as f64 / interval;
                if !w.app_limited || sample >= self.btl_bw() {
                    self.bw.push_back((self.busy, sample));
                    expire(&mut self.bw, self.busy, window);
                }
                self.on_queue(w, sample, now);
            }
            self.first_sent_at = w.at;
            if !w.app_limited {
                self.on_round(now);
            }
        }
        self.delivered_at = now;
    }

    /// A standing queue (see the module docs): `sample`, taken over the loaded round trip of
    /// `w`, replaces the estimate. One late batch of acks (a busy viewer) is not a queue: it
    /// must last a round trip. Under `MIN_CAP` in flight the queue is not this sender's.
    fn on_queue(&mut self, w: Write, sample: f64, now: f64) {
        let bare = self.min_rtt();
        if !bare.is_finite() {
            return;
        }
        // Startup queues by filling the cap; a sender with less to send than that does not.
        let limit = if self.startup && !w.app_limited { QUEUED_RTTS_STARTUP } else { QUEUED_RTTS };
        if now - w.at <= limit * bare + ACK_SLACK_MS || w.ahead < MIN_CAP {
            self.queued_since = None;
            return;
        }
        if now - *self.queued_since.get_or_insert(now) < bare {
            return;
        }
        let old = self.btl_bw();
        if sample < old {
            if sample < DEEP_CUT * old {
                self.lost_bw = self.lost_bw.max(old);
            }
            self.startup = false;
            self.full_bw = sample;
            self.bw.clear();
            self.bw.push_back((self.busy, sample));
        }
    }

    /// Startup's end, checked once per round on acknowledgements taken while the sender was
    /// not application-limited.
    fn on_round(&mut self, now: f64) {
        if self.got >= self.round_end {
            self.round_end = self.sent;
            let bw = self.btl_bw();
            if bw >= FULL_BW_GROWTH * self.full_bw {
                self.full_bw = bw;
                self.full_bw_rounds = 0;
            } else {
                self.full_bw_rounds += 1;
                if self.full_bw_rounds >= FULL_BW_ROUNDS {
                    if self.startup && self.lost_bw > 0.0 {
                        self.search_at = now + self.search_wait;
                        self.search_wait *= 2.0;
                    }
                    self.startup = false;
                }
            }
            if bw >= 0.9 * self.lost_bw {
                self.lost_bw = 0.0;
                self.search_wait = SEARCH_WAIT_MS;
            } else if !self.startup && self.queued_since.is_none() && now >= self.search_at {
                self.startup = true;
                self.full_bw = bw;
                self.full_bw_rounds = 0;
            }
        }
    }

    /// A probe holds bulk for at most a round trip (200 ms at least), as BBR's ProbeRTT: frames
    /// that are never held (a playing video's tile events, many a second) can keep a few bytes
    /// in flight for good, and bulk must not wait for a drain that never comes. Its samples
    /// then stand for the round trip until the next probe.
    fn end_probe(&mut self, now: f64) {
        let stale = self.active && self.exact_at.is_none_or(|t| now - t > RTT_WINDOW_MS);
        if !stale {
            self.probe_from = None;
            return;
        }
        let from = *self.probe_from.get_or_insert(now);
        let rtt = self.min_rtt();
        if now - from > if rtt.is_finite() { rtt.max(200.0) } else { 200.0 } {
            self.exact_at = Some(now);
            self.probe_from = None;
        }
    }

    /// Ten round trips of busy time.
    fn bw_window(&self) -> f64 {
        let rtt = self.min_rtt();
        if rtt.is_finite() { (BW_WINDOW_RTTS * rtt).max(MIN_BW_WINDOW_MS) } else { RTT_WINDOW_MS }
    }

    /// The bottleneck rate (bytes/ms): the maximum delivery rate over the window.
    fn btl_bw(&self) -> f64 {
        self.bw.iter().map(|&(_, r)| r).fold(0.0, f64::max)
    }

    fn bdp(&self) -> f64 {
        let rtt = self.min_rtt();
        if rtt.is_finite() { self.btl_bw() * rtt } else { 0.0 }
    }

    /// The link's round trip: the smallest recent sample, less the write's own transmission
    /// at the link's rate. The correction never takes more than half a sample: with a rate
    /// seen below the link's it would overshoot, and a round trip estimated near zero holds
    /// the cap at its floor, which keeps the rate seen low (A13: 1 ms on a 90 ms link, 8 KB
    /// in flight, ~40 KB/s for 30 s).
    fn min_rtt(&self) -> f64 {
        let link = self.btl_bw();
        self.rtts.iter().map(|&(_, r, size)| corrected(r, size, link)).fold(f64::INFINITY, f64::min)
    }

    /// Size of the next bulk piece: about 20 ms of the link, 4-64 KB. Small pieces keep the
    /// wait behind one short.
    pub fn piece(&self) -> usize {
        ((self.btl_bw() * 20.0) as usize).clamp(4 * 1024, 64 * 1024)
    }

    /// The bottleneck rate estimate (bytes/s; 0 before the first sample).
    pub fn rate(&self) -> f64 {
        self.btl_bw() * 1000.0
    }

    /// Bytes written and not yet acknowledged.
    pub fn in_flight(&self) -> u64 {
        self.sent - self.got
    }

    /// The cap on bytes in flight for bulk writes.
    pub fn cap(&self) -> u64 {
        let bdp = self.bdp();
        let floor = (2 * self.piece() as u64).max(MIN_CAP);
        let gain = if self.restart.is_some() {
            1.0
        } else if self.startup {
            STARTUP_GAIN
        } else {
            CAP_GAIN
        };
        ((gain * bdp) as u64).max(floor)
    }

    /// Bulk is held back to measure the round trip (the bytes in flight must drain first).
    pub fn probing(&self) -> bool {
        self.active && self.exact_at.is_none_or(|t| self.now - t > RTT_WINDOW_MS) && self.in_flight() > 0
    }

    /// May a bulk write go now? Not while the link's round trip needs measuring and bytes
    /// are still in flight.
    pub fn bulk_open(&self) -> bool {
        if !self.active {
            return true;
        }
        !self.probing() && self.in_flight() < if self.silent() { MIN_CAP } else { self.cap() }
    }

    /// Still in startup (for the trace log).
    pub fn in_startup(&self) -> bool {
        self.startup
    }

    /// Current estimates, for the trace log: (rate bytes/s, min rtt ms, cap, in flight).
    pub fn state(&self) -> (f64, f64, u64, u64) {
        (self.btl_bw() * 1000.0, self.min_rtt(), self.cap(), self.in_flight())
    }
}

/// Drops samples older than the window, always keeping the newest.
fn expire(q: &mut VecDeque<(f64, f64)>, now: f64, window: f64) {
    while q.len() > 1 && q.front().is_some_and(|&(t, _)| now - t > window) {
        q.pop_front();
    }
}

/// A round-trip sample less its write's own transmission at the link's rate (at most half).
fn corrected(r: f64, size: u64, link: f64) -> f64 {
    if link > 0.0 { (r - size as f64 / link).max(0.5 * r).max(1.0) } else { r }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A simulated path to one viewer. `rate(t)`: the bottleneck in bytes/ms; `owd`: one-way
    /// delay in ms.
    struct Sim {
        rate: Box<dyn Fn(f64) -> f64>,
        owd: f64,
        /// The viewer acknowledges as the player does, every 16 KB or 20 ms after the first
        /// unacknowledged byte (else every arrival at once).
        batched: bool,
        /// `(from, ms)`: the link delivers nothing either way meanwhile (what arrives in it
        /// arrives at its end).
        stall: Option<(f64, f64)>,
        /// Bulk bursts `(at, bytes)`; `None`: bulk is always waiting.
        bursts: Option<Vec<(f64, u64)>>,
    }

    struct Run {
        p: Pacer,
        /// The worst queueing delay a small frame written after `settle` would see, and when.
        worst: f64,
        worst_at: f64,
        /// Bytes delivered in each 100 ms.
        delivered: Vec<u64>,
        /// The largest cap seen after the stall.
        cap_after: u64,
        /// For each burst: (the cap when it began, when its last byte reached the viewer).
        bursts: Vec<(u64, f64)>,
        /// Every round-trip sample a write saw (sent -> acknowledged).
        loaded_rtts: Vec<f64>,
    }

    impl Sim {
        fn link(rate: f64, owd: f64) -> Self {
            Sim { rate: Box::new(move |_| rate), owd, batched: false, stall: None, bursts: None }
        }

        /// The viewer joins mid-burst: 32 KB of frames (never held) go first, then bulk whenever
        /// the pacer allows. PING/PONG every second from the join (the ping waits behind what is
        /// on the link).
        fn run(&self, ms: f64, settle: f64) -> Run {
            let owd = self.owd;
            let held = |t: f64| match self.stall {
                Some((s, d)) if t >= s && t < s + d => s + d,
                _ => t,
            };
            let mut p = Pacer::default();
            let mut cap_after = 0u64;
            let mut unacked_since: Option<f64> = None;
            let mut acked_n = 0u64;
            let mut got_n = 0u64;
            p.on_got(0, 0.0); // the viewer's opening GOT {n: 0}
            let mut now = 0.0;
            let mut link_free_at = 0.0f64; // when the link has finished sending everything written
            let mut last_arrival = 0.0f64;
            let mut arrivals: VecDeque<(f64, u64)> = VecDeque::new(); // (arrives at viewer, cumulative)
            let mut acks: VecDeque<(f64, u64)> = VecDeque::new(); // (ack arrives at server, n)
            let mut pongs: VecDeque<(f64, f64)> = VecDeque::new(); // (pong arrives, ping sent)
            let mut sends: VecDeque<(u64, f64)> = VecDeque::new(); // (cumulative, sent at)
            let mut loaded_rtts = Vec::new();
            let mut next_ping = 0.0;
            let mut worst: f64 = 0.0;
            let mut worst_at = 0.0;
            let mut delivered = vec![0u64; (ms / 100.0) as usize + 1];
            let mut last_n = 0;
            let mut bulk_left = 0u64;
            let mut burst_i = 0;
            let mut bursts: Vec<(u64, f64)> = Vec::new();
            let mut burst_end: Vec<u64> = Vec::new();
            let send = |p: &mut Pacer, bytes: u64, now: f64, link_free_at: &mut f64, last_arrival: &mut f64, arrivals: &mut VecDeque<(f64, u64)>| {
                p.on_write(bytes as usize, now);
                *link_free_at = link_free_at.max(now) + bytes as f64 / (self.rate)(now);
                let t = held(*link_free_at + owd).max(*last_arrival);
                *last_arrival = t;
                arrivals.push_back((t, p.sent));
            };
            for _ in 0..4 {
                send(&mut p, 8 * 1024, now, &mut link_free_at, &mut last_arrival, &mut arrivals);
            }
            while now < ms {
                if self.stall.is_some_and(|(s, d)| now > s + d) {
                    cap_after = cap_after.max(p.cap());
                }
                if let Some(b) = &self.bursts
                    && burst_i < b.len()
                    && now >= b[burst_i].0
                {
                    bulk_left += b[burst_i].1;
                    bursts.push((p.cap(), f64::NAN));
                    burst_end.push(p.sent + bulk_left);
                    burst_i += 1;
                }
                while acks.front().is_some_and(|&(t, _)| t <= now) {
                    let (_, n) = acks.pop_front().unwrap();
                    while sends.front().is_some_and(|&(end, _)| end <= n) {
                        loaded_rtts.push(now - sends.pop_front().unwrap().1);
                    }
                    p.on_got(n, now);
                }
                while arrivals.front().is_some_and(|&(t, _)| t <= now) {
                    let (t, n) = arrivals.pop_front().unwrap();
                    let last = delivered.len() - 1;
                    delivered[((t / 100.0) as usize).min(last)] += n - last_n;
                    last_n = n;
                    for (i, &end) in burst_end.iter().enumerate() {
                        if n >= end && bursts[i].1.is_nan() {
                            bursts[i].1 = t;
                        }
                    }
                    if self.batched {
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
                    if link_free_at.max(now) - now > worst {
                        worst = link_free_at.max(now) - now;
                        worst_at = now;
                    }
                }
                let waiting = self.bursts.is_none() || bulk_left > 0;
                if waiting && p.bulk_open() {
                    let piece = if self.bursts.is_some() { (p.piece() as u64).min(bulk_left) } else { p.piece() as u64 };
                    bulk_left = bulk_left.saturating_sub(piece);
                    send(&mut p, piece, now, &mut link_free_at, &mut last_arrival, &mut arrivals);
                    sends.push_back((p.sent, now));
                } else {
                    // As the hub does: nothing bulk under the cap, or bulk held for the probe.
                    if !waiting || p.probing() {
                        p.on_idle();
                    }
                    now += 1.0;
                }
            }
            Run { p, worst, worst_at, delivered, cap_after, bursts, loaded_rtts }
        }
    }

    #[test]
    fn a_viewer_joining_mid_burst_ramps_to_the_link_rate_and_small_frames_wait_little() {
        // (KB/s, one-way ms): a fast and a slow link, US <-> Frankfurt and India <-> Frankfurt.
        for (kbps, owd) in [(10_000.0, 45.0), (10_000.0, 80.0), (100.0, 45.0), (100.0, 80.0)] {
            let rate = kbps * 1024.0 / 1000.0; // bytes per ms
            // The estimate doubles per round trip from 16 KB: it fills the bandwidth-delay
            // product in log2(BDP / 16 KB) round trips. Allowed: that plus 2, plus the one
            // round trip the join's RTT probe takes (the frames ahead drain first).
            let rtt_ms = 2.0 * owd;
            let bdp = rate * rtt_ms;
            let gate = ((bdp / MIN_CAP as f64).log2().max(0.0) + 3.0) * rtt_ms;
            // Small frames: once startup saw the rate stop growing (two rounds) and drained the
            // queue its 2.885 x gain built (up to two bandwidth-delay products: two or three
            // more; at 100 KB/s with a 90 ms round trip, where the 16 KB floor is two BDPs, ten
            // in all). That queue is the price of reaching the link in a few round trips.
            let r = Sim::link(rate, owd).run(8000.0, gate + 10.0 * rtt_ms);
            let (p, worst, delivered) = (&r.p, r.worst, &r.delivered);
            // From the gate on, every round trip carries at least 80% of the link (ack-clocked
            // sending is bursty within one).
            let from = (gate / 100.0).ceil() as usize;
            let per = (rtt_ms / 100.0).ceil() as usize;
            let low = (from..delivered.len() - per).map(|i| delivered[i..i + per].iter().sum::<u64>() as f64 / (rate * 100.0 * per as f64)).fold(f64::INFINITY, f64::min);
            let first = delivered.iter().position(|&d| d as f64 >= 0.8 * rate * 100.0).map(|i| (i + 1) * 100);
            let (est, rtt, cap, _) = p.state();
            eprintln!("{kbps} KB/s, rtt {rtt_ms}: 80% of the link first at {first:?} ms (gate {gate:.0} ms), lowest after the gate {:.0}%, worst wait after the gate {worst:.0} ms at {:.0} ms, cap {} KB, rate est {:.0} KB/s, rtt est {rtt:.0}", low * 100.0, r.worst_at, cap / 1024, est / 1024.0);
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
            let r = Sim { batched: true, ..Sim::link(rate, owd) }.run(6000.0, gate);
            let (est, rtt, cap, _) = r.p.state();
            let from = (gate / 100.0).ceil() as usize;
            let per = (rtt_ms / 100.0).ceil() as usize;
            let low = (from..r.delivered.len() - per).map(|i| r.delivered[i..i + per].iter().sum::<u64>() as f64 / (rate * 100.0 * per as f64)).fold(f64::INFINITY, f64::min);
            eprintln!("{kbps} KB/s, rtt {rtt_ms}: lowest after {gate:.0} ms {:.0}%, cap {} KB, rate est {:.0} KB/s, rtt est {rtt:.0}", low * 100.0, cap / 1024, est / 1024.0);
            assert!(low >= 0.7, "{kbps} KB/s: {:.0}% of the link after {gate:.0} ms", low * 100.0);
            assert!(rtt >= 0.5 * rtt_ms, "{kbps} KB/s: round trip estimate {rtt:.0} ms on a {rtt_ms} ms link");
            assert!(cap >= MIN_CAP);
        }
    }

    /// A playing video sends small tile-event frames all the time, so some bytes are always
    /// in flight. The round-trip probe used to hold bulk until they drained, which never
    /// happened: after 10 s the media lane (and every asset) stopped for good. A probe now
    /// ends after a round trip.
    #[test]
    fn constant_small_frames_never_hold_bulk_for_good() {
        let mut p = Pacer::default();
        let (rtt, mut now, mut sent, mut acks) = (150.0, 0.0, 0u64, std::collections::VecDeque::new());
        let mut held_since: Option<f64> = None;
        let mut longest: f64 = 0.0;
        while now < 30_000.0 {
            // A 600-byte frame every 33 ms (never paced), acknowledged a round trip later.
            p.on_write(600, now);
            sent += 600;
            acks.push_back((now + rtt, sent));
            while acks.front().is_some_and(|&(t, _)| t <= now) {
                let (t, n) = acks.pop_front().unwrap();
                p.on_got(n, t);
            }
            if p.bulk_open() {
                held_since = None;
            } else {
                let from = *held_since.get_or_insert(now);
                longest = longest.max(now - from);
            }
            now += 33.0;
        }
        assert!(longest < 2.0 * rtt + 200.0, "bulk held for {longest:.0} ms");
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
            let r = Sim { batched: true, stall: Some((12_000.0, 11_000.0)), ..Sim::link(rate, owd) }.run(30_000.0, 0.0);
            let (est, rtt, cap, _) = r.p.state();
            let bdp = rate * rtt_ms;
            eprintln!("{kbps} KB/s: after the stall cap at most {} KB (2 BDP {} KB), now cap {} KB, rtt est {rtt:.0}, rate est {:.0} KB/s", r.cap_after / 1024, (2.0 * bdp) as u64 / 1024, cap / 1024, est / 1024.0);
            assert!((r.cap_after as f64) < 3.0 * bdp + MIN_CAP as f64, "{kbps} KB/s: cap {} KB after the stall", r.cap_after / 1024);
            assert!(rtt < 2.0 * rtt_ms, "{kbps} KB/s: round trip {rtt:.0} ms");
            // And it carries the link again after it.
            let after = (25_000 / 100)..(29_000 / 100);
            let mean = r.delivered[after.clone()].iter().sum::<u64>() as f64 / (after.len() as f64 * rate * 100.0);
            assert!(mean > 0.8, "{kbps} KB/s: {:.0}% of the link after the stall", mean * 100.0);
        }
    }

    #[test]
    fn a_small_frame_waits_at_most_about_one_round_trip_at_any_rate() {
        // 100 KB/s, 1 MB/s, 10 MB/s, with a 160 ms round trip (India <-> Frankfurt).
        for (kbps, owd) in [(100.0, 80.0), (1000.0, 80.0), (10_000.0, 80.0)] {
            let rate = kbps * 1024.0 / 1000.0; // bytes per ms
            // After startup: at 10 MB/s it fills a 1.6 MB bandwidth-delay product in about 2 s.
            let r = Sim::link(rate, owd).run(20_000.0, 3000.0);
            let (est, rtt, cap, _) = r.p.state();
            eprintln!("{kbps} KB/s: cap {} KB, worst wait {:.0} ms, rate est {:.0} KB/s, min rtt {rtt:.0} ms, worst at {:.0} ms", cap / 1024, r.worst, est / 1024.0, r.worst_at);
            // Within 1.5 round trips (2 x one-way delay), plus the piece on the wire.
            assert!(r.worst <= 1.5 * 2.0 * owd + r.p.piece() as f64 / rate, "{kbps} KB/s: a small frame waited {:.0} ms", r.worst);
            assert!(est > 0.6 * rate * 1000.0, "{kbps} KB/s: the rate estimate ({:.0}) reaches the link", est / 1024.0);
        }
    }

    /// Real congestion is a lower maximum over a whole window: when the link drops from 1 MB/s
    /// to 100 KB/s, the estimate follows within about ten round trips, and small frames wait
    /// about a round trip again soon after.
    #[test]
    fn the_estimate_falls_within_a_window_when_the_link_slows() {
        let (owd, drop_at) = (80.0, 6000.0);
        let rate = move |t: f64| if t < drop_at { 1024.0 } else { 102.4 };
        let sim = Sim { rate: Box::new(rate), batched: true, ..Sim::link(0.0, owd) };
        let fast = sim.run(drop_at, 0.0).p.state().0;
        let window = BW_WINDOW_RTTS * 2.0 * owd;
        let slow = sim.run(drop_at + 3.0 * window, 0.0).p.state().0;
        eprintln!("fast {:.0} KB/s, {:.0} ms after the drop {:.0} KB/s", fast / 1024.0, 3.0 * window, slow / 1024.0);
        assert!(fast > 0.8 * 1024.0 * 1000.0, "fast {fast:.0} B/s");
        assert!(slow < fast / 4.0, "fast {fast:.0} B/s, {:.0} ms after the link slowed {slow:.0} B/s", 3.0 * window);
        let r = sim.run(30_000.0, drop_at + 5.0 * window);
        assert!(r.worst <= 1.5 * 2.0 * owd + r.p.piece() as f64 / 102.4 + 100.0, "a small frame waited {:.0} ms on the slowed link", r.worst);
    }

    /// The Daytona preview proxy, Mac (India) -> Frankfurt, as measured with a plain WebSocket
    /// echo through it: every new connection starts slow and ramps up over a few seconds, and
    /// now and then the path carries a fraction of its rate for seconds; under load the round
    /// trip is 2-3x the bare one or more. Bulk comes in bursts with idle gaps (a page's assets,
    /// then nothing), the viewer acks in batches. Before, one low sample taken with a little
    /// bulk waiting halved the rate, the cap fell to 16 KB and never climbed back (730 KB took
    /// 15 s at 18-60 KB/s on a ~1 MB/s link). Now the cap stays near the bandwidth-delay
    /// product through the gaps, and a 730 KB page drains in about the link's time.
    #[test]
    fn behind_the_proxy_with_slow_spells_and_idle_gaps_a_page_drains_at_the_link_rate() {
        for kbps in [500.0, 1000.0, 1500.0] {
            let r_full = kbps * 1024.0 / 1000.0;
            let owd = 75.0;
            let rtt_ms = 2.0 * owd;
            // Ramps from 1/8 over 3 s; slow spells at 10% (3 s) and 20% (1.5 s).
            let rate = move |t: f64| {
                let ramp = (0.125 + t / 3000.0).min(1.0);
                let spell = if (6000.0..9000.0).contains(&t) { 0.1 } else if (14_000.0..15_500.0).contains(&t) { 0.2 } else { 1.0 };
                r_full * ramp * spell
            };
            let bursts = vec![(500.0, 300 * 1024), (2500.0, 8 * 1024), (2800.0, 40 * 1024), (5000.0, 120 * 1024), (5300.0, 6 * 1024), (8000.0, 200 * 1024), (9500.0, 60 * 1024), (12_000.0, 730 * 1024), (14_200.0, 100 * 1024), (19_000.0, 730 * 1024)];
            let sim = Sim { rate: Box::new(rate), batched: true, bursts: Some(bursts.clone()), ..Sim::link(0.0, owd) };
            let r = sim.run(24_000.0, 0.0);
            let mut rtts = r.loaded_rtts.clone();
            rtts.sort_by(f64::total_cmp);
            let (p50, p90) = (rtts[rtts.len() / 2], rtts[rtts.len() * 9 / 10]);
            let bdp = r_full * rtt_ms;
            let (est, rtt, cap, _) = r.p.state();
            eprintln!("{kbps} KB/s: loaded rtt p50 {p50:.0} p90 {p90:.0} ms (bare {rtt_ms}), est {:.0} KB/s, rtt est {rtt:.0}, cap {} KB, BDP {} KB", est / 1024.0, cap / 1024, bdp as u64 / 1024);
            // Bulk in flight cannot be recalled: what the pacer queues on the path is what a new
            // page's keyframe waits behind (2 x rate x round trip queued a whole round trip).
            assert!(p50 < 2.0 * rtt_ms, "{kbps} KB/s: the pacer's queue doubles the round trip: p50 {p50:.0}");
            for (i, &(at, bytes)) in bursts.iter().enumerate() {
                let (cap, done) = r.bursts[i];
                let took = done - at;
                let link = bytes as f64 / r_full;
                eprintln!("  burst {i}: {} KB at {at:.0} ms, cap {} KB, done in {took:.0} ms (full link alone {link:.0} ms)", bytes / 1024, cap / 1024);
                if bytes == 730 * 1024 {
                    // The cap is what the link last showed: never above 3 BDP, and it climbs
                    // from there by doubling per round trip, so the page takes the link's time
                    // plus those round trips and one more.
                    assert!((cap as f64) <= 3.0 * bdp + MIN_CAP as f64, "{kbps} KB/s: cap {} KB at the page (BDP {} KB)", cap / 1024, bdp as u64 / 1024);
                    let climb = (bdp / cap as f64).log2().max(0.0).ceil();
                    assert!(took <= 1.2 * link + (climb + 2.0) * rtt_ms, "{kbps} KB/s: 730 KB took {took:.0} ms (link {link:.0} ms, cap {} KB)", cap / 1024);
                }
            }
            // The last bulk before the last page went in a slow spell: the page starts from that
            // rate (its time is checked above) and leaves the cap near the BDP.
            assert!(cap as f64 >= 0.75 * bdp, "{kbps} KB/s: cap {} KB after the last page (BDP {} KB)", cap / 1024, bdp as u64 / 1024);
        }
    }

    /// Commons, India <-> Frankfurt, 23 Dec: a page's images showed 856 KB/s, then the path fell
    /// to about 40 KB/s for seconds. The estimate held the old maximum for 4 s and 160 KB stayed
    /// in flight, with live sound behind it. The cap follows the link within about a round trip
    /// of the queue showing, and the link's rate is found again soon after the spell.
    #[test]
    fn a_collapsed_link_is_seen_from_its_queue_and_found_again_after() {
        let owd = 75.0;
        let rate = |t: f64| if (6000.0..12_000.0).contains(&t) { 40.0 * 1.024 } else { 800.0 * 1.024 };
        let sim = Sim { rate: Box::new(rate), batched: true, ..Sim::link(0.0, owd) };
        let full = sim.run(5900.0, 0.0).p.state().2;
        let cut = sim.run(7000.0, 0.0).p.state();
        eprintln!("cap {} KB before, {} KB 1 s into the spell (rate {:.0} KB/s)", full / 1024, cut.2 / 1024, cut.0 / 1024.0);
        assert!(cut.2 < full / 4, "cap {} KB 1 s into the spell, {} KB before", cut.2 / 1024, full / 1024);
        let r = sim.run(16_000.0, 0.0);
        let after = 13_500 / 100..15_500 / 100;
        let mean = r.delivered[after.clone()].iter().sum::<u64>() as f64 / (after.len() as f64 * 800.0 * 102.4);
        eprintln!("1.5-3.5 s after the spell: {:.0}% of the link", mean * 100.0);
        assert!(mean > 0.8, "{:.0}% of the link 1.5 s after the spell", mean * 100.0);
    }

    /// Live video at 125 KB/s on a link last seen at 1 MB/s, and the path goes silent for 3 s
    /// as it starts (Commons, 23 Dec: 134 KB went in flight in the first second, sound behind
    /// it). What is written into the silence stays at what a few round trips carry.
    #[test]
    fn a_silent_path_is_not_filled_up_to_an_old_cap() {
        let mut p = Pacer::default();
        let (rtt, mut now) = (150.0, 0.0);
        let mut acks: VecDeque<(f64, u64)> = VecDeque::new();
        let (mut most, mut known) = (0, 0);
        while now < 8000.0 {
            p.at(now);
            while acks.front().is_some_and(|&(t, _)| t <= now) {
                let (t, n) = acks.pop_front().unwrap();
                p.on_got(n, t);
            }
            let bytes = if now < 3000.0 { 10 * 1024 } else { 1250 }; // 1 MB/s of bulk, then video
            if p.bulk_open() {
                p.on_write(bytes, now);
                let t = now + rtt;
                acks.push_back((if (4000.0..7000.0).contains(&t) { 7000.0 } else { t }, p.sent));
            }
            if now == 3000.0 {
                known = p.cap();
            }
            if now > 4000.0 {
                most = most.max(p.in_flight());
            }
            now += 10.0;
        }
        assert!(known > 100 * 1024, "the link was known to carry more: cap {known}");
        assert!(most < 80 * 1024, "{} KB in flight into the silence", most / 1024);
    }

    /// A connection whose first seconds crawl (Commons run, 23 Dec: 3.6 KB/s, round trips of
    /// 320-630 ms from the first message) or go silent, on a link that is then good: what was
    /// measured in them never keeps the connection slow.
    #[test]
    fn a_crawling_start_never_keeps_the_connection_slow() {
        for (kbps, owd) in [(800.0, 75.0), (4000.0, 75.0)] {
            for (name, crawl, stall) in [("crawl", 3.6, None), ("silence", kbps, Some((0.0, 4500.0))), ("silence after 200 ms", kbps, Some((200.0, 4500.0)))] {
                for batched in [false, true] {
                    let rate = move |t: f64| if t < 5000.0 { crawl * 1.024 } else { kbps * 1.024 };
                    // The bytes written into the crawl take their time at its rate.
                    let r = Sim { rate: Box::new(rate), batched, stall, ..Sim::link(0.0, owd) }.run(30_000.0, 0.0);
                    let at = |s: usize| r.delivered[s * 10..(s + 1) * 10].iter().sum::<u64>() as f64 / (kbps * 1024.0);
                    let good = (0..29).find(|&s| at(s) > 0.8);
                    eprintln!("{kbps} KB/s, {name}, batched {batched}: at 80% of the link from second {good:?}; last second {:.0}%", at(28) * 100.0);
                    assert!(good.is_some_and(|s| s <= 20) && at(28) > 0.8, "{kbps} KB/s, {name}: stays slow");
                }
            }
        }
    }

    #[test]
    fn an_idle_viewer_does_not_lower_the_estimate_and_an_unpaced_one_is_not_held() {
        let mut p = Pacer::default();
        assert!(p.bulk_open(), "never acknowledged: not paced");
        p.on_write(MIN_CAP as usize, 0.0);
        p.on_got(0, 1.0);
        assert!(!p.bulk_open(), "paced from the first GOT");
        p.on_got(MIN_CAP, 160.0);
        let r = p.state().0;
        assert!(r > 0.0);
        // The sender runs out of bulk; a trickle of small frames is acknowledged slowly.
        for i in 1..=20 {
            p.on_idle();
            p.on_write(200, 160.0 + i as f64 * 300.0);
            p.on_got(MIN_CAP + i * 200, 160.0 + i as f64 * 300.0 + 160.0);
        }
        assert_eq!(p.state().0, r, "app-limited samples never lower the estimate");
    }
}
