//! Fan-out of published events to viewers: sequence numbers, the ring buffer, the current
//! state (for late joins and slow viewers), the asset store, per-viewer send queues, and who
//! holds control. Sans-IO: the server moves bytes, the hub decides what they are.

use crate::frame::{self, Resume};
use crate::pace::Pacer;
use crate::subset::Subsets;
use domcast_cdp::engine::diff_trees;
use domcast_format::{
    CSS_MIME, CanEvent, DcastArchive, DcastEvent, SheetTexts, EventPayload, FrameSnapshot, InpEvent, KfEvent, NavKind, PtrEvent, PtrKind, ScrEvent, VirtualDom,
};
use serde_json::json;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Bytes;

#[derive(Debug, Clone)]
pub struct HubConfig {
    /// How long sent frames stay available for `RESUME`.
    pub ring: Duration,
    /// A viewer whose queued frames exceed this gets a fresh keyframe instead.
    pub max_queue_bytes: usize,
    /// ... or whose oldest sendable frame is older than this.
    pub max_queue_age: Duration,
}

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            ring: Duration::from_secs(60),
            max_queue_bytes: 4 << 20,
            max_queue_age: Duration::from_secs(2),
        }
    }
}

/// Wall clock in ms since the Unix epoch (the clock `serverTime` and `t0` use).
pub fn wall_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64() * 1000.0).unwrap_or(0.0)
}

#[derive(Clone)]
pub(crate) struct Asset {
    hash: String,
    mime: String,
    /// Content encoding of `bytes` (SCHEMA.md: gzip for text-like mimes), as files store it.
    enc: Option<&'static str>,
    /// The bytes as sent.
    pub(crate) bytes: Arc<Vec<u8>>,
    /// Assets a stylesheet text references (its fonts, images): a frame that uses the
    /// stylesheet needs them too.
    refs: Arc<Vec<String>>,
    /// A font's subset, standing in for the file `hash` (its version).
    sub: Option<u32>,
    /// Sent once nothing else waits: a font file whose subset is in use.
    late: bool,
}

impl Asset {
    /// What it blocks (`layout_class`); 3: nothing.
    fn class(&self) -> u8 {
        if self.late { 3 } else { layout_class(&self.mime) }
    }

    /// Version `v` of the subset of font `hash`.
    pub(crate) fn subset(hash: String, mime: String, raw: Vec<u8>, v: u32) -> Self {
        Self { sub: Some(v), ..Self::encoded(hash, mime, raw) }
    }

    /// Names these bytes (a subset's hash is the whole file's).
    fn key(&self) -> String {
        self.sub.map_or_else(|| self.hash.clone(), |v| format!("{}#{v}", self.hash))
    }

    fn new(hash: String, mime: String, raw: Vec<u8>) -> Self {
        let refs = Arc::new(if mime == CSS_MIME {
            frame::referenced_assets(&String::from_utf8_lossy(&raw), &[]).into_iter().collect()
        } else {
            Vec::new()
        });
        let mut a = Self::encoded(hash, mime, raw);
        a.refs = refs;
        a
    }

    fn encoded(hash: String, mime: String, raw: Vec<u8>) -> Self {
        if domcast_format::compressible_mime(&mime) {
            use std::io::Write;
            // The default level: the bytes cross a link many times slower than this runs (a
            // 3.8 MB stylesheet: 404 KB, against 668 KB at the fast level). It runs outside the
            // hub's lock (see `WirePrep`).
            let mut gz = flate2::write::GzEncoder::new(Vec::with_capacity(raw.len() / 4 + 64), flate2::Compression::default());
            if gz.write_all(&raw).is_ok()
                && let Ok(bytes) = gz.finish()
            {
                return Self { hash, mime, enc: Some(domcast_format::ENC_GZIP), bytes: Arc::new(bytes), refs: Arc::default(), sub: None, late: false };
            }
        }
        Self { hash, mime, enc: None, bytes: Arc::new(raw), refs: Arc::default(), sub: None, late: false }
    }
}

struct Out {
    bytes: Bytes,
    /// Bytes of a large frame already written in pieces.
    off: usize,
    needs: Vec<String>,
    at: Instant,
    /// An `ACK` frame's seq: a reset may drop stale state frames, never an ack.
    ack: Option<u64>,
    /// A new document's keyframe (traced as it goes out).
    doc: bool,
}

#[derive(Default)]
struct Lanes {
    /// PING/PONG/control: sent before anything else, never dropped.
    urgent: VecDeque<Bytes>,
    /// KF/EVENTS/END in seq order. Never waits for assets: the page shows at once and its
    /// assets fill in as they land (the viewer resolves `dcast://a/<hash>` on arrival).
    frames: VecDeque<Out>,
    frame_bytes: usize,
    /// Real-time media, worthless once late (see [`Lanes::queue_media`]). Sound goes before
    /// everything but control: a gap in it is heard, and a run is a few hundred bytes.
    sound: VecDeque<MediaOut>,
    /// Pictures (pixel tile frames), chunked and paced, before every asset and in turn with the
    /// pieces of a large state frame.
    media: VecDeque<MediaOut>,
    /// The front picture's event went out, and this much of its bytes.
    media_started: bool,
    media_off: usize,
    /// The front sound run's event went out; its bytes are next.
    media_sound_started: bool,
    /// The last paced piece was a state frame's: a waiting picture goes next.
    media_turn: bool,
    /// Tracks the viewer can decode a further delta frame of: their last key frame and all
    /// since were queued.
    decodable: HashSet<(u32, u32)>,
    /// Pictures dropped (superseded or too old), media bytes written (of them sound), and the
    /// longest a picture waited for the link (ms), since the budget last looked.
    media_dropped: u64,
    media_sent: u64,
    sound_sent: u64,
    media_waited: f64,
    /// Sound bytes written in the last whole interval (a second).
    sound_rate: f64,
    /// Assets to send, chunked, whenever no frame waits; `WANT` moves the viewer's visible
    /// ones to the front.
    assets: VecDeque<Asset>,
    /// Pacing of bulk bytes (asset pieces, pieces of large frames) by the viewer's acks.
    pacer: Pacer,
    /// Clock origin for the pacer.
    t0: Option<Instant>,
    asset_off: usize,
    /// Assets set aside part-sent (a stylesheet went ahead): where each resumes.
    paused: HashMap<String, usize>,
    /// Hashes the viewer has (sent on this connection, or announced with HAVE).
    sent: HashSet<String>,
    /// Where on this connection each sent asset ends (bytes written through its last piece):
    /// a viewer that has received less has it still on the way.
    ends: HashMap<String, u64>,
    queued: HashSet<String>,
    /// Fonts the viewer has as a subset: the version last written whole.
    subs: HashMap<String, u32>,
    /// What it was last told its subsets lack (`Hub::font_notices`), by font.
    noticed: HashMap<String, String>,
    /// The whole files of those fonts, sent when nothing else waits.
    later: VecDeque<Asset>,
    /// Fell behind: new frames are dropped until the queue drains, then it gets the state.
    behind: bool,
    /// The highest ack dropped with a backlog; sent with the catch-up state.
    lost_ack: Option<u64>,
    /// END is queued: close once everything before it is sent.
    closing: bool,
    /// Trace: when the pacer state was last logged.
    traced_at: f64,
    /// When the last part-sent frame finished: the frames behind it waited for the link, not
    /// in a queue, until then.
    unblocked: Option<Instant>,
    /// Assets the document this viewer is sent uses (its keyframe's and later frames'
    /// references), and those only dead documents used: a `WANT` for one of those (the old page
    /// is shown until the new one's gate opens) sends nothing.
    doc: HashSet<String>,
    stale: HashSet<String>,
}

/// A media event (a whole `MEDIA` frame) and its asset. `track`: `(epoch, id)` of a tile frame;
/// `None` for sound.
#[derive(Clone)]
struct MediaOut {
    event: Bytes,
    a: Asset,
    track: Option<(u32, u32)>,
    key: bool,
    at: Instant,
}

impl MediaOut {
    fn waited_ms(&self) -> f64 {
        self.at.elapsed().as_secs_f64() * 1000.0
    }
}

/// The tile encoders' rate. `out` is what they read: `rate`, or 0 while no viewer's link takes
/// more pictures ([`Client::backed_up`]): frames are then skipped before they are coded (the
/// newest is coded once the lane has drained), so the frame rate falls to what the link
/// carries and no coded frame has to be dropped.
#[derive(Default)]
struct MediaRate {
    rate: AtomicU64,
    out: Arc<AtomicU64>,
}

impl MediaRate {
    fn set(&self, bps: u64) {
        self.rate.store(bps, Ordering::Relaxed);
        if self.out.load(Ordering::Relaxed) != 0 {
            self.out.store(bps, Ordering::Relaxed);
        }
    }
    fn hold(&self) {
        self.out.store(0, Ordering::Relaxed);
    }
    fn release(&self) {
        self.out.store(self.rate.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

/// A tile track: `(epoch, id)`.
type TrackId = (u32, u32);

/// The real-time media an event carries (its asset, its track, is it a key frame), if any.
fn media_of(ev: &DcastEvent) -> Option<(&str, Option<TrackId>, bool)> {
    match &ev.payload {
        EventPayload::Tile(t) => t.a.as_deref().map(|a| (a, Some((t.epoch, t.id)), t.key)),
        EventPayload::Aud(a) => Some((&a.a, None, true)),
        _ => None,
    }
}

/// Sound that would be heard later than this is not played (the viewer's longest playout
/// delay), so it is not sent into a queue that long, and dropped once it is this old.
const SOUND_MAX_MS: f64 = 1000.0;

/// Pixel tile frames and audio runs: real-time media (`Lanes::media`).
pub fn is_media_mime(mime: &str) -> bool {
    mime == "video/x-dcast-tile" || mime == "audio/x-dcast-opus"
}

/// Frames up to this size are written whole and never held by the pacer; larger ones go in
/// pieces (`FRAME_PART`), paced like asset bytes, so control messages pass between them.
const SMALL_FRAME: usize = 16 * 1024;

impl Lanes {
    /// A new document's keyframe is queued: the state frames before it describe a document the
    /// viewer will never show, so they are dropped, a part-sent one too (the viewer drops its
    /// pieces when the keyframe arrives). Acks, `MISSING` and `END` stay. Nothing for the dead
    /// document goes ahead of the new one (its assets: `Client::abandon_document`).
    fn supersede(&mut self) {
        self.frames.retain(|f| !matches!(f.bytes[0], frame::KF | frame::EVENTS));
        self.frame_bytes = self.frames.iter().map(|f| f.bytes.len()).sum();
    }

    /// The document being sent uses these assets.
    fn uses(&mut self, needs: &[String]) {
        for h in needs {
            self.stale.remove(h);
            self.doc.insert(h.clone());
        }
    }

    /// The part-sent asset at the front leaves it, keeping where it was.
    fn set_aside(&mut self) {
        if self.asset_off > 0
            && let Some(a) = self.assets.front()
        {
            self.paused.insert(a.key(), self.asset_off);
            self.asset_off = 0;
        }
    }

    /// Trace: a new document's keyframe goes out (its first and last bytes), with the pacer.
    fn trace_out(&self, bytes: &[u8], first: bool, last: bool) {
        if crate::trace_on() {
            let seq = u32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
            crate::trace(json!({ "ev": "kfout", "t": wall_ms(), "seq": seq, "first": first, "last": last, "bytes": bytes.len(), "q": self.state() }));
        }
    }

    /// Queue state for the trace log: frames and bytes waiting, assets queued, bytes in flight.
    fn state(&self) -> serde_json::Value {
        let (rate, rtt, cap, inflight) = self.pacer.state();
        let asset_bytes: usize = self.assets.iter().map(|a| a.bytes.len()).sum::<usize>() - self.asset_off.min(self.assets.front().map_or(0, |a| a.bytes.len()));
        json!({ "frames": self.frames.len(), "frameBytes": self.frame_bytes, "assets": self.assets.len(), "assetBytes": asset_bytes, "media": self.media.len(), "sound": self.sound.len(),
            "rate": rate.round(), "rtt": if rtt.is_finite() { rtt.round() } else { -1.0 }, "cap": cap, "inflight": inflight, "behind": self.behind, "startup": self.pacer.in_startup() })
    }

    fn now_ms(&mut self) -> f64 {
        self.t0.get_or_insert_with(Instant::now).elapsed().as_secs_f64() * 1000.0
    }

    /// Bulk bytes wait for the pacer: assets, or a large frame at the front.
    fn bulk_waiting(&self) -> bool {
        !self.assets.is_empty() || !self.later.is_empty() || !self.media.is_empty() || self.frames.front().is_some_and(|f| f.bytes.len() > SMALL_FRAME)
    }

    /// What to write next: control first; then state frames in order (small ones whole, large
    /// ones in paced pieces); then asset pieces, paced. Never a backlog of bulk bytes ahead of
    /// a frame beyond what the pacer allows.
    fn next_write(&mut self) -> Option<Bytes> {
        if let Some(b) = self.urgent.pop_front() {
            return Some(b);
        }
        if let Some(b) = self.next_sound() {
            return Some(b);
        }
        // Pictures take turns with a large state frame's pieces; a new document's keyframe
        // (the page's first paint) goes first.
        if self.media_turn && self.frames.front().is_some_and(|f| !f.doc && (f.off > 0 || f.bytes.len() > SMALL_FRAME)) && self.pacer.bulk_open()
            && let Some(b) = self.next_picture()
        {
            return Some(b);
        }
        if let Some(f) = self.frames.front_mut() {
            if f.bytes.len() <= SMALL_FRAME && f.off == 0 {
                let f = self.frames.pop_front().expect("front");
                self.frame_bytes -= f.bytes.len();
                if f.doc {
                    self.trace_out(&f.bytes, true, true);
                }
                return Some(f.bytes);
            }
            if !self.pacer.bulk_open() {
                return None;
            }
            let piece = self.pacer.piece();
            self.media_turn = true;
            let f = self.frames.front_mut().expect("front");
            let part = frame::frame_part(&f.bytes, f.off, piece);
            let first = f.off == 0;
            f.off = (f.off + piece).min(f.bytes.len());
            let (doc, last, whole) = (f.doc, f.off >= f.bytes.len(), f.bytes.clone());
            if last {
                let f = self.frames.pop_front().expect("front");
                self.frame_bytes -= f.bytes.len();
                self.unblocked = Some(Instant::now());
            }
            if doc && (first || last) {
                self.trace_out(&whole, first, last);
            }
            return Some(Bytes::from(part));
        }
        if !self.pacer.bulk_open() {
            return None;
        }
        if let Some(b) = self.next_picture() {
            return Some(b);
        }
        if self.assets.is_empty() {
            let a = self.later.pop_front()?;
            self.queued.insert(a.hash.clone());
            self.assets.push_back(a);
        }
        let a = self.assets.front().cloned()?;
        if self.asset_off == 0
            && let Some(off) = self.paused.remove(&a.key())
        {
            self.asset_off = off;
        }
        let off = self.asset_off;
        let piece = self.pacer.piece();
        let chunk = frame::asset_chunk_sized(0, &a.hash, &a.mime, a.enc, a.sub, &a.bytes, off, piece);
        self.asset_off = (off + piece).min(a.bytes.len());
        if self.asset_off >= a.bytes.len() {
            self.assets.pop_front();
            self.asset_off = 0;
            self.queued.remove(&a.hash);
            self.ends.insert(a.hash.clone(), self.pacer.written() + chunk.len() as u64);
            if let Some(v) = a.sub {
                self.subs.insert(a.hash, v);
            } else {
                self.subs.remove(&a.hash);
                self.sent.insert(a.hash);
            }
        }
        Some(Bytes::from(chunk))
    }
}

impl Lanes {
    /// The next sound message: a run's event, then its bytes. Not paced (it is under 1% of what
    /// the cap is for), but not written into a queue it would leave too late to be played.
    fn next_sound(&mut self) -> Option<Bytes> {
        while !self.media_sound_started && self.sound.front().is_some_and(|m| m.waited_ms() > SOUND_MAX_MS) {
            self.sound.pop_front();
        }
        let m = self.sound.front()?;
        if self.media_sound_started {
            let chunk = frame::asset_chunk_sized(0, &m.a.hash, &m.a.mime, m.a.enc, None, &m.a.bytes, 0, m.a.bytes.len());
            self.sound.pop_front();
            self.media_sound_started = false;
            self.sound_sent += chunk.len() as u64;
            self.media_sent += chunk.len() as u64;
            return Some(Bytes::from(chunk));
        }
        let rate = self.pacer.rate();
        if rate > 0.0 && self.pacer.in_flight() as f64 / rate * 1000.0 > SOUND_MAX_MS {
            return None;
        }
        self.media_sound_started = true;
        self.sound_sent += m.event.len() as u64;
        Some(m.event.clone())
    }

    /// The next piece of the picture lane: a frame's event, then its bytes. (The caller checked
    /// the pacer.)
    fn next_picture(&mut self) -> Option<Bytes> {
        self.media_turn = false;
        let m = self.media.front()?;
        if !self.media_started {
            self.media_started = true;
            self.media_waited = self.media_waited.max(m.waited_ms());
            self.media_sent += m.event.len() as u64;
            self.media_turn = true;
            return Some(m.event.clone());
        }
        let piece = self.pacer.piece();
        let off = self.media_off;
        let chunk = frame::asset_chunk_sized(0, &m.a.hash, &m.a.mime, m.a.enc, None, &m.a.bytes, off, piece);
        self.media_off = (off + piece).min(m.a.bytes.len());
        if self.media_off >= m.a.bytes.len() {
            self.media.pop_front();
            self.media_off = 0;
            self.media_started = false;
        }
        self.media_sent += chunk.len() as u64;
        Some(Bytes::from(chunk))
    }

    /// Queues a media event with its asset. A track's key frame makes its queued, unstarted
    /// frames obsolete (the key decodes without them), so they are dropped: a viewer behind the
    /// link skips to the newest picture instead of replaying the past. Pictures waiting longer
    /// than `max_age` are dropped whole. A frame whose references were dropped is not queued:
    /// each track resumes at its next key frame.
    fn queue_media(&mut self, m: MediaOut, max_age: Duration) {
        let Some(track) = m.track else {
            self.sound.push_back(m);
            return;
        };
        let started = usize::from(self.media_started);
        let before = self.media.len();
        if m.key {
            let mut i = 0;
            self.media.retain(|q| {
                i += 1;
                i <= started || q.track != m.track
            });
            self.decodable.insert(track);
        }
        if self.media.get(started).is_some_and(|q| q.at.elapsed() > max_age) {
            for q in self.media.drain(started..) {
                self.decodable.remove(&q.track.expect("a picture"));
            }
            if m.key {
                self.decodable.insert(track);
            }
        }
        self.media_dropped += (before - self.media.len()) as u64;
        if self.decodable.contains(&track) {
            self.media.push_back(m);
        }
    }

    /// The oldest picture the link has not taken yet has waited this long (ms).
    fn picture_age(&self) -> f64 {
        self.media.get(usize::from(self.media_started)).map_or(0.0, MediaOut::waited_ms)
    }
}

/// One connected viewer: its send queue. The server's writer drains it with [`Client::next`].
pub struct Client {
    pub id: u64,
    /// The connection authenticated with the control token.
    pub can_control: bool,
    joined: AtomicBool,
    closed: AtomicBool,
    lanes: Mutex<Lanes>,
    /// Inputs `(seq, reads begun when they settled)` not acked yet.
    settled: Mutex<Vec<(u64, u64)>>,
    notify: Notify,
    media_rate: Arc<MediaRate>,
}

impl Client {
    fn new(id: u64, can_control: bool, media_rate: Arc<MediaRate>) -> Self {
        Self {
            id,
            can_control,
            joined: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            lanes: Mutex::new(Lanes::default()),
            settled: Mutex::new(Vec::new()),
            notify: Notify::new(),
            media_rate,
        }
    }

    /// Next message to write; `None` when the connection should close.
    pub async fn next(&self, hub: &Mutex<Hub>) -> Option<Bytes> {
        loop {
            match self.poll_next() {
                Poll::Send(b) => return Some(b),
                Poll::Close => return None,
                Poll::NeedState => hub.lock().unwrap().catch_up(self),
                Poll::Idle => self.notify.notified().await,
            }
        }
    }

    fn poll_next(&self) -> Poll {
        if self.closed.load(Ordering::Acquire) {
            return Poll::Close;
        }
        let mut l = self.lanes.lock().unwrap();
        let now = l.now_ms();
        if crate::trace_on() && now - l.traced_at >= 250.0 && (l.pacer.in_flight() > 0 || l.bulk_waiting()) {
            l.traced_at = now;
            crate::trace(json!({ "ev": "pace", "t": wall_ms(), "client": self.id, "q": l.state() }));
        }
        l.pacer.at(now);
        let out = l.next_write();
        if l.picture_age() <= MEDIA_MIN_QUEUE_MS {
            self.media_rate.release();
        }
        if let Some(b) = &out {
            l.pacer.on_write(b.len(), now);
            return Poll::Send(out.unwrap());
        }
        // Nothing bulk to send under the cap (or bulk held to measure the round trip): the
        // link is not full, so the pacer's next samples measure the sender, not the link.
        if !l.bulk_waiting() || l.pacer.probing() {
            l.pacer.on_idle();
        }
        if l.behind && l.frames.is_empty() {
            return Poll::NeedState;
        }
        if l.closing {
            return Poll::Close;
        }
        Poll::Idle
    }

    /// The viewer has received `n` bytes in total on this connection (`GOT`).
    pub fn got(&self, n: usize) {
        let mut l = self.lanes.lock().unwrap();
        let now = l.now_ms();
        l.pacer.on_got(n as u64, now);
        drop(l);
        self.notify.notify_one();
    }

    /// A round trip measured by PING/PONG (ms).
    pub fn rtt(&self, ms: f64) {
        let mut l = self.lanes.lock().unwrap();
        let now = l.now_ms();
        l.pacer.on_rtt(ms, now);
    }

    pub fn push_urgent(&self, bytes: Vec<u8>) {
        self.lanes.lock().unwrap().urgent.push_back(Bytes::from(bytes));
        self.notify.notify_one();
    }

    /// The viewer already has these assets (its cache).
    pub fn have(&self, hashes: impl IntoIterator<Item = String>) {
        let mut l = self.lanes.lock().unwrap();
        for h in hashes {
            l.sent.insert(h);
        }
        // Drop queued copies it now has (not the one being chunked).
        let busy = if l.asset_off > 0 { l.assets.front().map(|a| a.hash.clone()) } else { None };
        let Lanes { assets, sent, queued, later, .. } = &mut *l;
        later.retain(|a| !sent.contains(&a.hash));
        assets.retain(|a| Some(&a.hash) == busy.as_ref() || !sent.contains(&a.hash));
        queued.retain(|h| assets.iter().any(|a| &a.hash == h));
        self.notify.notify_one();
    }

    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.notify.notify_one();
    }

    pub fn is_joined(&self) -> bool {
        self.joined.load(Ordering::Acquire)
    }

    /// The document sent so far is dying (a load committed) or dead (`dead`: the epoch of the new
    /// document, whose keyframe exists): its queued assets are dropped and no more pieces of a
    /// part-sent one go (it is set aside, and resumes where it was only if asked for again or the
    /// new document uses it). Once dead, its assets are stale: a WANT for one sends nothing, and
    /// its pixel tracks' queued, unstarted frames are dropped (sound is the tab's, not the
    /// document's: it goes on). (A load whose document never comes, e.g. a download or a 204,
    /// leaves the page as it was: its WANTs are still answered.)
    fn abandon_document(&self, dead: Option<u32>) {
        let mut l = self.lanes.lock().unwrap();
        l.set_aside();
        l.assets.clear();
        l.queued.clear();
        l.later.clear();
        l.noticed.clear();
        if let Some(epoch) = dead {
            let old = std::mem::take(&mut l.doc);
            l.stale.extend(old);
            let started = usize::from(l.media_started);
            let mut i = 0;
            l.media.retain(|m| {
                i += 1;
                i <= started || m.track.is_none_or(|(e, _)| e == epoch)
            });
            l.decodable.retain(|t| t.0 == epoch);
        }
    }

    /// The viewer needs these assets now, most urgent first: they go to the front of their class
    /// in its asset lane (stylesheets, fonts, the rest; after the one being chunked). One only a
    /// dead document uses is not sent (the old page is shown until the new one's gate opens and
    /// still asks): nothing for a dead document goes on the link. A WANT is otherwise authoritative: the viewer knows what it
    /// holds, so even an asset sent before is sent again, and one the hub lacks is `MISSING`.
    /// Never silence.
    /// `received`: the bytes the viewer had received on this connection when it asked. An asset
    /// whose last piece was written past that is on its way, not lost: not sent twice.
    pub fn want(&self, hub: &Mutex<Hub>, hashes: &[String], received: Option<u64>) {
        let hub = hub.lock().unwrap();
        let mut l = self.lanes.lock().unwrap();
        // What the viewer needs first (its stylesheets, fonts) goes ahead of a part-sent asset
        // of a later class, as in `queue_assets`.
        // Assets only a dead document uses are not sent.
        let current = |l: &Lanes, h: &String| !l.stale.contains(h);
        let first = hashes.iter().find(|h| current(&l, h)).and_then(|h| hub.assets.get(h)).map(Asset::class);
        if first.is_some_and(|c| l.assets.front().is_some_and(|f| f.class() > c)) {
            l.set_aside();
        }
        let keep = usize::from(l.asset_off > 0);
        let mut front = Vec::new();
        let mut missing = Vec::new();
        for h in hashes {
            if !current(&l, h) || l.assets.iter().take(keep).any(|a| &a.hash == h) || front.iter().any(|a: &Asset| &a.hash == h) {
                continue;
            }
            if let (Some(n), Some(&end)) = (received, l.ends.get(h))
                && (l.sent.contains(h) || l.subs.contains_key(h))
                && end > n
            {
                continue;
            }
            l.sent.remove(h);
            if let Some(i) = l.assets.iter().position(|a| &a.hash == h) {
                front.extend(l.assets.remove(i).map(|a| Asset { late: false, ..a }));
            } else if let Some(a) = hub.subsets.get(h).or_else(|| hub.assets.get(h)) {
                l.queued.insert(h.clone());
                if a.sub.is_some() {
                    hub.queue_later(&mut l, h);
                }
                front.push(a.clone());
            } else {
                missing.push(h.clone());
            }
        }
        // Each goes to the front of its class: what blocks the first paint (stylesheets, then
        // fonts) stays ahead of the rest, whatever order the viewer asks in.
        for c in 0..=2 {
            let at = keep + l.assets.iter().skip(keep).take_while(|q| q.class() < c).count();
            for (i, a) in front.iter().filter(|a| a.class() == c).enumerate() {
                l.assets.insert(at + i, a.clone());
            }
        }
        if !missing.is_empty() {
            l.urgent.push_back(hub.missing_frame(&missing));
        }
        if crate::trace_on() {
            let state = |h: &String| {
                let a = hub.assets.get(h).map(|a| a.mime.as_str()).unwrap_or("-");
                format!("{h}:{a}:{}", if l.sent.contains(h) { "sent" } else if missing.contains(h) { "missing" } else if l.assets.iter().any(|q| &q.hash == h) { "queued" } else { "?" })
            };
            crate::trace(json!({ "ev": "want", "t": wall_ms(), "client": self.id, "hashes": hashes.iter().take(12).map(state).collect::<Vec<_>>() }));
        }
        drop(l);
        self.notify.notify_one();
    }

    /// Queue state for the trace log: frames and bytes waiting, assets queued, bytes in flight.
    pub fn queue_state(&self) -> serde_json::Value {
        self.lanes.lock().unwrap().state()
    }

    /// For the media budget: what the link carries beside the sound (bytes/s, 0 before it is
    /// measured), and whether pictures wait for it longer than a round trip, or were dropped.
    /// `sent`: also the media bytes written since the last such call, which starts a new interval.
    fn media_signal(&self, new_interval: bool) -> (f64, bool, u64) {
        let mut l = self.lanes.lock().unwrap();
        let (rate, rtt, _, _) = l.pacer.state();
        let limit = if rtt.is_finite() { rtt.max(MEDIA_MIN_QUEUE_MS) } else { MEDIA_MIN_QUEUE_MS };
        let congested = l.media_dropped > 0 || l.media_waited.max(l.picture_age()) > limit;
        let sent = l.media_sent;
        // Sound is constant-rate: its bytes over the last interval are its rate.
        let room = if rate > 0.0 { (rate - l.sound_rate).max(1.0) } else { 0.0 };
        if new_interval {
            l.sound_rate = l.sound_sent as f64;
            (l.media_dropped, l.media_waited, l.media_sent, l.sound_sent) = (0, 0.0, 0, 0);
        }
        (room, congested, sent)
    }

    /// The link takes no more pictures for now: the oldest has waited over `MEDIA_MIN_QUEUE_MS`.
    fn backed_up(&self) -> bool {
        self.lanes.lock().unwrap().picture_age() > MEDIA_MIN_QUEUE_MS
    }

    /// Bytes waiting in the frame lane (for tests and stats).
    pub fn queued_bytes(&self) -> usize {
        self.lanes.lock().unwrap().frame_bytes
    }
}

enum Poll {
    Send(Bytes),
    Close,
    /// Caught up after falling behind: queue the current state.
    NeedState,
    Idle,
}

struct RingEntry {
    seq: u32,
    at: Instant,
    bytes: Bytes,
    needs: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct HubStats {
    pub seq: u32,
    pub clients: usize,
    /// Fresh keyframes sent to slow viewers instead of their backlog.
    pub resets: u64,
    pub ring_frames: usize,
    pub assets: usize,
    pub bytes_published: u64,
    /// Same-document keyframes sent to connected viewers as the equivalent diff.
    pub kf_as_diff: u64,
    /// Same-document keyframes whose diff did not reproduce them (sent as keyframes).
    pub kf_kept: u64,
}

/// Outcome of a control request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlChange {
    Granted,
    Unchanged,
    Denied,
}

pub struct Hub {
    cfg: HubConfig,
    seq: u32,
    ring: VecDeque<RingEntry>,
    state: Option<VirtualDom>,
    last_t: u64,
    assets: HashMap<String, Asset>,
    /// Current subsets of platform fonts, by their font's hash (see `subset`).
    subsets: HashMap<String, Asset>,
    /// By font, what each older version of its subset lacks for the document shown.
    lacks: HashMap<String, Vec<String>>,
    clients: HashMap<u64, Arc<Client>>,
    next_client: u64,
    t0: Option<f64>,
    ended: bool,
    controller: Option<u64>,
    dialog: Option<serde_json::Value>,
    stats: HubStats,
    /// `<style>` text nodes of the published stream, to find their text updates.
    sheet_texts: SheetTexts,
    /// Media assets (tile frames, audio runs) by when they were added: kept as long as the
    /// ring (a resume replays them), then dropped. Never a growing store of past video.
    media_assets: VecDeque<(Instant, String)>,
    /// The tile frames of the last `ring`, for a viewer that resumes.
    media_ring: VecDeque<MediaOut>,
    /// Bits/s the pixel tile encoders may produce (see [`Hub::update_media_budget`]).
    media_rate: Arc<MediaRate>,
    media_budget_at: AtomicU64,
    /// The budget before the last cuts: grown back to faster than past it.
    media_good: AtomicU64,
    /// When the last tile frame was published.
    tile_at: Option<Instant>,
    /// The epoch of the last keyframe published: the document viewers are sent. (The state's
    /// epoch moves at a load's `nav`, before the new document's keyframe.)
    doc_epoch: Option<u32>,
}

/// Tile bits/s before any viewer's link is measured, and the bounds of the budget (the top is
/// past what a full-HD track needs at its best quality).
pub const MEDIA_BUDGET_START: u64 = 1_000_000;
const MEDIA_BUDGET_MIN: u64 = 100_000;
const MEDIA_BUDGET_MAX: u64 = 20_000_000;
/// Media waiting this long is a queue even on a link with a shorter round trip (a frame or two).
const MEDIA_MIN_QUEUE_MS: f64 = 50.0;
/// The budget may grow to this much of a link's measured rate: a quarter more, as the pacer's
/// own cap, to find a faster link.
const MEDIA_PROBE_GAIN: f64 = 1.25;
/// No picture for this long: the next one starts the video again.
const MEDIA_RESTART: Duration = Duration::from_secs(2);

/// What an asset blocks: 0 stylesheet text, 1 font (both layout), 2 the rest.
fn layout_class(mime: &str) -> u8 {
    if mime == CSS_MIME {
        0
    } else if mime.starts_with("font/") || mime.contains("font-woff") || mime == "application/vnd.ms-fontobject" {
        1
    } else {
        2
    }
}

/// The events as sent: stylesheet text as `text/css` assets (SCHEMA.md §3.1), the same
/// references a file of the session has. `put` stores a text and returns its hash, or `None`
/// to leave it inline.
/// Assets made ready (encoded) away from the hub's lock: [`Hub::insert`] adds them.
#[derive(Default)]
pub struct Prepared(Vec<Asset>, Vec<(String, Vec<String>)>);

/// The producer's side of [`on_the_wire`]: stylesheet texts become refs, and their assets (and
/// the recorder's) are encoded before the hub's lock is taken, so a large stylesheet never
/// stalls the viewers' frames. The hub's own pass then finds nothing left to do.
#[derive(Default)]
pub struct WirePrep {
    texts: SheetTexts,
    /// Stylesheet texts already prepared (by hash).
    seen: std::collections::HashSet<String>,
    subsets: Subsets,
}

impl WirePrep {
    pub fn events(&mut self, events: &[DcastEvent]) -> (Vec<DcastEvent>, Prepared) {
        let (mut ready, mut lacks) = (Vec::new(), Vec::new());
        let (seen, subsets) = (&mut self.seen, &mut self.subsets);
        let wire = on_the_wire(events, &mut self.texts, |text| {
            let hash = DcastArchive::asset_hash(text.as_bytes());
            if seen.insert(hash.clone()) {
                subsets.css(&hash, text);
                ready.push(Asset::new(hash.clone(), CSS_MIME.into(), text.as_bytes().to_vec()));
            }
            Some(hash)
        });
        for s in self.subsets.events(&wire, || serde_json::to_string(&wire).unwrap_or_default()) {
            ready.extend(s.new);
            lacks.push((s.hash, s.lacks));
        }
        (wire, Prepared(ready, lacks))
    }

    pub fn asset(&mut self, hash: String, mime: String, bytes: Vec<u8>) -> Prepared {
        self.subsets.font(&hash, &mime, &bytes);
        if mime == CSS_MIME {
            self.subsets.css(&hash, &String::from_utf8_lossy(&bytes));
        }
        Prepared(vec![Asset::new(hash, mime, bytes)], Vec::new())
    }
}

fn on_the_wire(events: &[DcastEvent], texts: &mut SheetTexts, mut put: impl FnMut(&str) -> Option<String>) -> Vec<DcastEvent> {
    let mut out = events.to_vec();
    for ev in &mut out {
        texts.visit_event(ev, &mut |v: &mut String| {
            if !v.is_empty()
                && domcast_format::sheet_text_ref(v).is_none()
                && let Some(h) = put(v)
            {
                *v = DcastArchive::asset_url(&h);
            }
        });
    }
    out
}

impl Hub {
    pub fn new(cfg: HubConfig) -> Self {
        Self {
            cfg,
            seq: 0,
            ring: VecDeque::new(),
            state: None,
            last_t: 0,
            assets: HashMap::new(),
            subsets: HashMap::new(),
            lacks: HashMap::new(),
            clients: HashMap::new(),
            next_client: 1,
            t0: None,
            ended: false,
            controller: None,
            dialog: None,
            stats: HubStats::default(),
            sheet_texts: SheetTexts::default(),
            media_assets: VecDeque::new(),
            media_ring: VecDeque::new(),
            media_rate: Arc::new(MediaRate { rate: AtomicU64::new(MEDIA_BUDGET_START), out: Arc::new(AtomicU64::new(MEDIA_BUDGET_START)) }),
            media_budget_at: AtomicU64::new(0),
            media_good: AtomicU64::new(0),
            tile_at: None,
            doc_epoch: None,
        }
    }

    /// The tile encoders' rate budget (bits/s; 0: code nothing for now), shared with the recorder.
    pub fn media_budget(&self) -> Arc<AtomicU64> {
        self.media_rate.out.clone()
    }

    /// Adjusts the media budget, as WebRTC's congestion control (GCC) does. When a viewer's
    /// pictures wait for the link (longer than a round trip, or some were dropped), it drops at
    /// once to 85% of what that link measurably delivers beside the sound. Once a second without
    /// that, and while the media used at least half the budget (less proves nothing about the
    /// link), it grows: 50% up to what it was before the cut, 8% past it, and never past
    /// `MEDIA_PROBE_GAIN` times what the slowest link has measurably delivered beside the sound
    /// (delivering more raises that measure, so a faster link is still found step by step). A link's rate can't be
    /// measured while the sender keeps under it, so growth is how a faster link is found; the
    /// media lane's queue is how a slower one shows.
    pub fn update_media_budget(&self) {
        let now = wall_ms() as u64;
        let whole = now >= self.media_budget_at.load(Ordering::Relaxed) + 1000;
        if whole {
            self.media_budget_at.store(now, Ordering::Relaxed);
        }
        let b = self.media_rate.rate.load(Ordering::Relaxed) as f64;
        let mut congested: Option<f64> = None;
        let (mut any, mut used) = (false, true);
        // The slowest link's measured room (bytes/s), once one is measured.
        let mut slowest = f64::INFINITY;
        for c in self.clients.values().filter(|c| c.is_joined()) {
            any = true;
            let (room, backed_up, sent) = c.media_signal(whole);
            used &= sent as f64 * 8.0 >= 0.5 * b;
            if room > 0.0 {
                slowest = slowest.min(room);
            }
            if backed_up {
                congested = Some(congested.map_or(room, |r: f64| r.min(room)));
            }
        }
        if !any {
            return;
        }
        let good = self.media_good.load(Ordering::Relaxed) as f64;
        let next = match congested {
            Some(room) if room > 0.0 => (room * 8.0 * 0.85).min(b),
            Some(_) if whole => b * 0.85,
            None if whole && used => (b * if b < good { 1.5 } else { 1.08 }).min(MEDIA_PROBE_GAIN * slowest * 8.0).max(b),
            _ => b,
        };
        if next < b {
            self.media_good.store(good.max(b) as u64, Ordering::Relaxed);
        } else if congested.is_none() && next >= good {
            self.media_good.store(0, Ordering::Relaxed);
        }
        self.media_rate.set(next.clamp(MEDIA_BUDGET_MIN as f64, MEDIA_BUDGET_MAX as f64) as u64);
    }

    /// Sends a media event with its asset in every viewer's media lane (see [`Lanes`]), outside
    /// the state's sequence.
    fn emit_media(&mut self, ev: &DcastEvent) {
        let Some((hash, track, key)) = media_of(ev) else { return };
        let Some(a) = self.assets.get(hash).cloned() else { return };
        self.apply(ev);
        let json = serde_json::to_vec(std::slice::from_ref(ev)).unwrap_or_default();
        let m = MediaOut { event: Bytes::from(frame::encode(frame::MEDIA, self.seq, &json)), a, track, key, at: Instant::now() };
        self.stats.bytes_published += m.event.len() as u64;
        self.expire_media();
        let joined: Vec<Arc<Client>> = self.clients.values().filter(|c| c.is_joined()).cloned().collect();
        if track.is_some() {
            if self.tile_at.is_none_or(|t| t.elapsed() > MEDIA_RESTART) {
                // Video starts (again): from at most half of what the slowest link last showed.
                let slowest = joined.iter().map(|c| c.media_signal(false).0).filter(|r| *r > 0.0).fold(f64::INFINITY, f64::min);
                let b = self.media_rate.rate.load(Ordering::Relaxed) as f64;
                if slowest * 8.0 * 0.5 < b {
                    self.media_good.fetch_max(b as u64, Ordering::Relaxed);
                    self.media_rate.set(((slowest * 8.0 * 0.5) as u64).max(MEDIA_BUDGET_MIN));
                }
            }
            self.tile_at = Some(m.at);
            self.media_ring.push_back(m.clone());
        }
        for c in &joined {
            c.lanes.lock().unwrap().queue_media(m.clone(), self.cfg.max_queue_age);
            c.notify.notify_one();
        }
        if track.is_some() && !joined.is_empty() {
            self.update_media_budget();
            if joined.iter().all(|c| c.backed_up()) {
                self.media_rate.hold();
            }
        }
    }

    /// Adds assets encoded by a [`WirePrep`].
    pub fn insert(&mut self, ready: Prepared) {
        self.lacks.extend(ready.1);
        for a in ready.0 {
            if a.sub.is_some() {
                self.subsets.insert(a.hash.clone(), a);
                continue;
            }
            if is_media_mime(&a.mime) {
                self.media_assets.push_back((Instant::now(), a.hash.clone()));
            }
            self.assets.entry(a.hash.clone()).or_insert(a);
        }
    }

    pub fn add_asset(&mut self, hash: String, mime: String, bytes: Vec<u8>) {
        if is_media_mime(&mime) {
            self.media_assets.push_back((Instant::now(), hash.clone()));
        }
        self.assets.insert(hash.clone(), Asset::new(hash, mime, bytes));
    }

    /// Drops media assets last added longer ago than the ring. (Media is by content: the same
    /// bytes, e.g. silence, come again and again, and each time renews them.)
    fn expire_media(&mut self) {
        while self.media_assets.front().is_some_and(|(at, _)| at.elapsed() > self.cfg.ring) {
            let (_, h) = self.media_assets.pop_front().expect("front");
            if !self.media_assets.iter().any(|(_, x)| *x == h) {
                self.assets.remove(&h);
            }
        }
        while self.media_ring.front().is_some_and(|m| m.at.elapsed() > self.cfg.ring) {
            self.media_ring.pop_front();
        }
    }

    /// Sends published events: each keyframe as a `KF` frame, runs of other events as one
    /// `EVENTS` frame. Every frame gets the next seq.
    ///
    /// A keyframe of the document viewers already show (the engine's periodic refresh) is sent
    /// as the events that turn the current state into it, when they reproduce it exactly.
    /// Viewers then update their replica in place instead of rebuilding it, so what they do
    /// locally (hover, selection, scroll position, caret) survives. Joining viewers still get a
    /// keyframe (of the current state), and the file keeps the engine's keyframes.
    pub fn publish(&mut self, events: &[DcastEvent]) {
        let mut run: Vec<DcastEvent> = Vec::new();
        for ev in events.iter().filter(|e| media_of(e).is_none()) {
            if let EventPayload::Kf(kf) = &ev.payload {
                if let Some(evs) = self.state.as_ref().filter(|_| self.doc_epoch == Some(kf.epoch)).and_then(|vd| kf_as_diff(vd, ev.t, kf)) {
                    self.stats.kf_as_diff += 1;
                    run.extend(evs);
                    continue;
                }
                if self.doc_epoch == Some(kf.epoch) {
                    self.stats.kf_kept += 1;
                }
                self.flush_run(&mut run);
                // One frame, never split: a part of a keyframe is a state the page never had
                // (a large one goes in paced pieces, applied once whole).
                self.emit(frame::KF, std::slice::from_ref(ev));
            } else {
                run.push(ev.clone());
            }
        }
        self.flush_run(&mut run);
        for ev in events {
            self.emit_media(ev);
        }
    }

    /// Sends the result of state read `index` as one `EVENTS` frame (a keyframe of the document
    /// shown too), so a viewer applies a read's changes at once. A new document's keyframe is a
    /// `KF` frame of its own (with the read's events before and after it around it): it
    /// supersedes what is queued for the old document, here and in the viewer, and is built out
    /// of sight until its first-paint gate opens, so the read still shows at once. Each viewer
    /// with inputs that settled before the read began first gets `ACK {s, seq}` naming the
    /// read's last frame (or `seq: null` when the read changed nothing), so acks and the state
    /// they describe are applied together.
    pub fn publish_read(&mut self, index: u64, events: &[DcastEvent]) {
        let mut acks: HashMap<u64, u64> = HashMap::new();
        for c in self.clients.values() {
            let mut st = c.settled.lock().unwrap();
            if let Some(s) = st.iter().filter(|(_, b)| *b < index).map(|(s, _)| *s).max() {
                st.retain(|(_, b)| *b >= index);
                acks.insert(c.id, s);
            }
        }
        // The read's events as one frame (a keyframe in it is whole: see `publish`); a new
        // document's keyframe as its own `KF` frame.
        let mut frames: Vec<(u8, Vec<DcastEvent>)> = vec![(frame::EVENTS, Vec::new())];
        for ev in events.iter().filter(|e| media_of(e).is_none()) {
            if let EventPayload::Kf(kf) = &ev.payload {
                if let Some(evs) = self.state.as_ref().filter(|_| self.doc_epoch == Some(kf.epoch)).and_then(|vd| kf_as_diff(vd, ev.t, kf)) {
                    self.stats.kf_as_diff += 1;
                    frames.last_mut().expect("one").1.extend(evs);
                    continue;
                }
                if self.doc_epoch == Some(kf.epoch) {
                    self.stats.kf_kept += 1;
                } else {
                    frames.push((frame::KF, vec![ev.clone()]));
                    frames.push((frame::EVENTS, Vec::new()));
                    continue;
                }
            }
            frames.last_mut().expect("one").1.push(ev.clone());
        }
        frames.retain(|f| !f.1.is_empty());
        // The ack names the read's last frame: the state it describes is complete there.
        let next = if frames.is_empty() { None } else { Some(self.seq + frames.len() as u32) };
        for (id, s) in &acks {
            if let Some(c) = self.clients.get(id).filter(|c| c.is_joined()) {
                let bytes = Bytes::from(frame::encode_json(frame::ACK, self.seq, &json!({ "s": s, "seq": next })));
                let mut l = c.lanes.lock().unwrap();
                if l.behind {
                    // The state it names is dropped; the catch-up keyframe carries the ack.
                    l.lost_ack = l.lost_ack.max(Some(*s));
                } else {
                    l.frame_bytes += bytes.len();
                    l.frames.push_back(Out { bytes, off: 0, needs: Vec::new(), at: Instant::now(), ack: Some(*s), doc: false });
                }
                drop(l);
                crate::trace(json!({ "ev": "ackq", "t": wall_ms(), "client": id, "s": s, "read": index, "q": c.queue_state() }));
            }
        }
        for (ty, f) in &frames {
            self.emit(*ty, f);
        }
        for ev in events {
            self.emit_media(ev);
        }
    }

    /// Input `s` from viewer `client` was dispatched and the page had a rendering opportunity
    /// when `begun` state reads had begun: the first read after that acks it.
    pub fn settled(&self, client: u64, s: u64, begun: u64) {
        if let Some(c) = self.clients.get(&client) {
            c.settled.lock().unwrap().push((s, begun));
        }
    }

    fn flush_run(&mut self, run: &mut Vec<DcastEvent>) {
        if !run.is_empty() {
            let evs = std::mem::take(run);
            self.emit(frame::EVENTS, &evs);
        }
    }

    fn emit(&mut self, ty: u8, events: &[DcastEvent]) {
        self.seq += 1;
        let assets = &mut self.assets;
        let wire = on_the_wire(events, &mut self.sheet_texts, |text| {
            let hash = DcastArchive::asset_hash(text.as_bytes());
            assets.entry(hash.clone()).or_insert_with(|| Asset::new(hash.clone(), CSS_MIME.into(), text.as_bytes().to_vec()));
            Some(hash)
        });
        let json = if ty == frame::KF {
            serde_json::to_string(&wire[0])
        } else {
            serde_json::to_string(&wire)
        }
        .unwrap_or_default();
        let (needs, missing) = self.needs(&json, &wire);
        let bytes = Bytes::from(frame::encode_json_bytes(ty, self.seq, json.as_bytes()));
        if crate::trace_on() {
            // Navigation milestones: the commit (`nav`) and the new document's keyframe, at their
            // capture time (engine timeline -> wall clock) and now, as sent.
            let t0 = self.t0.unwrap_or(0.0);
            for e in events.iter().filter(|e| matches!(e.payload, EventPayload::Nav(_) | EventPayload::Kf(_))) {
                let kind = if matches!(e.payload, EventPayload::Nav(_)) { "nav" } else { "kf" };
                crate::trace(json!({ "ev": "pub", "t": wall_ms(), "kind": kind, "at": t0 + e.t as f64, "seq": self.seq, "bytes": bytes.len(), "needs": needs.len() }));
            }
        }
        self.stats.bytes_published += bytes.len() as u64;
        // A new document: assets still queued for the old one are stale work. Drop them (the
        // viewer asks again with `WANT` for anything the new page references).
        let new_doc = events.iter().any(|e| matches!(&e.payload, EventPayload::Kf(k) if self.doc_epoch != Some(k.epoch)));
        for e in events {
            if let EventPayload::Kf(k) = &e.payload {
                self.doc_epoch = Some(k.epoch);
            }
        }
        // The old document dies when a load commits (its `nav`, often a few hundred ms before
        // the new keyframe) or, at the latest, at the new keyframe: its bulk stops at once.
        let leaving = events.iter().any(|e| matches!(&e.payload, EventPayload::Nav(n) if n.kind == NavKind::Load && self.doc_epoch != Some(n.epoch)));
        if new_doc || leaving {
            for c in self.clients.values() {
                c.abandon_document(new_doc.then_some(self.doc_epoch).flatten());
            }
        }
        if new_doc && crate::trace_on() {
            for c in self.clients.values().filter(|c| c.is_joined()) {
                crate::trace(json!({ "ev": "kfq", "t": wall_ms(), "client": c.id, "seq": self.seq, "bytes": bytes.len(), "q": c.queue_state() }));
            }
        }
        for ev in events {
            self.apply(ev);
        }
        let now = Instant::now();
        self.ring.push_back(RingEntry {
            seq: self.seq,
            at: now,
            bytes: bytes.clone(),
            needs: needs.clone(),
        });
        while self.ring.len() > 1 && self.ring.front().is_some_and(|e| now.duration_since(e.at) > self.cfg.ring) {
            self.ring.pop_front();
        }
        // Refs the hub cannot back follow the frame as `MISSING`, in order (and in the ring).
        let missing = (!missing.is_empty()).then(|| self.missing_frame(&missing));
        if let Some(m) = &missing {
            self.ring.push_back(RingEntry { seq: self.seq, at: now, bytes: m.clone(), needs: Vec::new() });
        }
        let clients: Vec<Arc<Client>> = self.clients.values().filter(|c| c.is_joined()).cloned().collect();
        for c in clients {
            self.deliver(
                &c,
                Out {
                    bytes: bytes.clone(),
                    off: 0,
                    needs: needs.clone(),
                    at: now,
                    ack: None,
                    doc: new_doc,
                },
            );
            if let Some(m) = &missing {
                self.deliver(&c, Out { bytes: m.clone(), off: 0, needs: Vec::new(), at: now, ack: None, doc: false });
            }
        }
    }

    /// The assets a frame references: those to queue, and those the hub cannot supply (sent
    /// as `MISSING`, so no viewer waits for them; every ref the hub itself makes is backed).
    fn needs(&self, json: &str, events: &[DcastEvent]) -> (Vec<String>, Vec<String>) {
        // The frame's refs and, transitively, those of the stylesheet texts it uses.
        let mut all: Vec<String> = frame::referenced_assets(json, events).into_iter().collect();
        let mut seen: HashSet<String> = all.iter().cloned().collect();
        let mut i = 0;
        while i < all.len() {
            if let Some(a) = self.assets.get(&all[i]) {
                for r in a.refs.iter() {
                    if seen.insert(r.clone()) {
                        all.push(r.clone());
                    }
                }
            }
            i += 1;
        }
        let (have, missing): (Vec<String>, Vec<String>) = all.into_iter().partition(|h| self.assets.contains_key(h));
        if !missing.is_empty() {
            crate::trace(json!({ "ev": "missing", "t": wall_ms(), "hashes": missing }));
        }
        (have, missing)
    }

    fn missing_frame(&self, missing: &[String]) -> Bytes {
        Bytes::from(frame::encode_json(frame::MISSING, self.seq, &json!({ "missing": missing })))
    }

    fn apply(&mut self, ev: &DcastEvent) {
        self.last_t = self.last_t.max(ev.t);
        // `t` -> server wall clock: the earliest emit seen (capture-to-emit delay ~ 0 then).
        let t0 = wall_ms() - ev.t as f64;
        self.t0 = Some(self.t0.map_or(t0, |old| old.min(t0)));
        match (&mut self.state, &ev.payload) {
            (None, EventPayload::Kf(kf)) => {
                self.state = Some(VirtualDom::from_frame(kf.epoch, &kf.frame));
            }
            (Some(vd), _) => {
                vd.apply_event(ev);
                vd.logs.clear();
                vd.net.clear();
            }
            (None, _) => {}
        }
    }

    /// Queues `out` for `c`. A viewer whose queue grows past the limits drops its backlog (all but
    /// a frame part-sent) and, once that has gone, gets the then-current state as a fresh
    /// keyframe.
    fn deliver(&mut self, c: &Client, out: Out) {
        let mut l = c.lanes.lock().unwrap();
        if l.behind {
            return;
        }
        if out.doc {
            l.supersede();
        }
        l.uses(&out.needs);
        self.font_notices(&mut l, if out.doc { Some(&out.needs) } else { None });
        self.queue_assets(&mut l, &out.needs);
        l.frame_bytes += out.bytes.len();
        l.frames.push_back(out);
        // Age counts from when a frame could go: frames behind a part-sent one (a keyframe on its
        // way) wait for the link, and a fresh keyframe in their place would only add to it (the
        // byte limit still holds). Wikipedia at a connection's slow start: a catch-up keyframe
        // (160 KB) went out after the first, and the page's stylesheets waited 13 s behind it.
        let stale = l.frames.front().is_some_and(|f| f.off == 0 && f.at.max(l.unblocked.unwrap_or(f.at)).elapsed() > self.cfg.max_queue_age);
        if stale || l.frame_bytes > self.cfg.max_queue_bytes {
            let lost = l.frames.iter().filter_map(|f| f.ack).max();
            l.lost_ack = l.lost_ack.max(lost);
            // A frame part-sent is finished: dropped, the link's bytes were wasted, and a viewer
            // whose link carries less than a keyframe per `max_queue_age` (a slow spell, the old
            // page's bulk still in flight) would get a fresh keyframe cut off again and again,
            // never one whole (stripe.com: 12 s with no frame).
            // (With any notice among them: the state brings its own.)
            l.noticed.clear();
            l.frames.retain(|f| f.off > 0);
            l.frame_bytes = l.frames.iter().map(|f| f.bytes.len()).sum();
            l.behind = true;
            self.stats.resets += 1;
        }
        drop(l);
        c.notify.notify_one();
    }

    /// A viewer that fell behind has drained its queue: send it the current state.
    fn catch_up(&self, c: &Client) {
        c.lanes.lock().unwrap().behind = false;
        // Acks dropped with the backlog, and everything settled so far, apply with the state.
        let lost = c.lanes.lock().unwrap().lost_ack.take();
        let s = c.settled.lock().unwrap().drain(..).map(|(s, _)| s).max().max(lost);
        if let Some(s) = s {
            let bytes = Bytes::from(frame::encode_json(frame::ACK, self.seq, &json!({ "s": s, "seq": self.seq })));
            let mut l = c.lanes.lock().unwrap();
            l.frame_bytes += bytes.len();
            l.frames.push_back(Out { bytes, off: 0, needs: Vec::new(), at: Instant::now(), ack: None, doc: false });
        }
        self.send_state(c);
        if self.ended {
            self.queue_end(c, self.last_t);
        }
    }

    /// Queues the assets a frame uses, by what they block: stylesheet texts first, then fonts
    /// (both are layout: the page's first paint waits for them, as in a browser), then the
    /// rest. A part-sent asset of a later class is set aside and resumes where it was. (The
    /// fonts here are the faces the page loaded: the recorder only has those bytes.)
    fn queue_assets(&self, l: &mut Lanes, needs: &[String]) {
        for h in needs {
            let subset = self.subsets.get(h);
            if subset.is_some() && l.subs.contains_key(h) {
                // (A larger one it needs: `font_notices`.)
                self.queue_later(l, h);
                continue;
            }
            if !l.sent.contains(h)
                && !l.queued.contains(h)
                && let Some(a) = subset.or_else(|| self.assets.get(h))
            {
                if a.sub.is_some() {
                    self.queue_later(l, h);
                }
                l.queued.insert(h.clone());
                self.queue_bulk(l, a);
            }
        }
    }

    /// Queues `a` behind its class; a part-sent asset of a later class is set aside.
    fn queue_bulk(&self, l: &mut Lanes, a: &Asset) {
        let class = a.class();
        if l.assets.front().is_some_and(|f| f.class() > class) {
            l.set_aside();
        }
        let at = l.assets.iter().take_while(|q| q.class() <= class).count();
        l.assets.insert(at, a.clone());
    }

    /// The whole file of a font the viewer has a subset of, once nothing else waits: later pages
    /// and sessions then need no font bytes, and text typed or added next no larger subset.
    fn queue_later(&self, l: &mut Lanes, h: &str) {
        if !l.sent.contains(h)
            && !l.later.iter().any(|a| a.hash == h)
            && !l.assets.iter().any(|a| a.hash == h && a.late)
            && let Some(a) = self.assets.get(h)
        {
            l.later.push_back(Asset { late: true, ..a.clone() });
        }
    }

    /// Before a frame: for each font it can draw with (the document's, or for a new document
    /// `needs`), whether the subset the viewer has lacks a character the page may now draw. Then a
    /// notice of those characters goes ahead of the frame, and the larger subset with the
    /// fonts. The frame does not wait for it here: the viewer knows whether the text it shows
    /// uses one of them.
    fn font_notices(&self, l: &mut Lanes, needs: Option<&[String]>) {
        for (h, a) in &self.subsets {
            if l.sent.contains(h) || !needs.map_or(l.doc.contains(h), |n| n.contains(h)) {
                continue;
            }
            // One still queued is exchanged for the newest.
            if let Some(i) = l.assets.iter().position(|q| q.hash == *h && q.sub.is_some_and(|v| Some(v) < a.sub)) {
                l.assets[i] = a.clone();
                if i == 0 {
                    l.asset_off = 0;
                }
            }
            let Some(v) = l.subs.get(h).copied() else { continue };
            let lacks = self.lacks.get(h).and_then(|x| x.get(v as usize - 1)).map_or("", String::as_str);
            if l.noticed.get(h).map_or("", String::as_str) == lacks {
                continue;
            }
            l.noticed.insert(h.clone(), lacks.to_string());
            if !lacks.is_empty() && !l.assets.iter().any(|q| q.hash == *h && q.sub.is_some()) {
                l.queued.insert(h.clone());
                self.queue_bulk(l, a);
            }
            let bytes = Bytes::from(frame::encode_json(frame::FONT, self.seq, &json!({ "hash": h, "sub": a.sub, "lacks": lacks })));
            l.frame_bytes += bytes.len();
            l.frames.push_back(Out { bytes, off: 0, needs: Vec::new(), at: Instant::now(), ack: None, doc: false });
        }
    }

    /// Queues the current state as a keyframe at the head seq, plus the state a keyframe
    /// cannot hold (element scroll offsets, canvas images, the cursor) as events.
    fn send_state(&self, c: &Client) {
        let Some(vd) = &self.state else { return };
        let epoch = vd.epoch;
        let kf = DcastEvent::new(
            self.last_t,
            EventPayload::Kf(KfEvent {
                epoch,
                frame: vd.to_frame_snapshot(),
                extra: Default::default(),
            }),
        );
        let mut extra = Vec::new();
        for (&id, &(x, y)) in &vd.scroll_map {
            if id != 0 {
                extra.push(DcastEvent::new(self.last_t, EventPayload::Scr(ScrEvent { epoch, id, x, y, extra: Default::default() })));
            }
        }
        for (&id, (asset, w, h)) in &vd.canvas_assets {
            extra.push(DcastEvent::new(
                self.last_t,
                EventPayload::Can(CanEvent {
                    epoch,
                    id,
                    asset: asset.clone(),
                    w: *w,
                    h: *h,
                    extra: Default::default(),
                }),
            ));
        }
        if let Some(cur) = &vd.cursor {
            extra.push(DcastEvent::new(
                self.last_t,
                EventPayload::Ptr(PtrEvent {
                    epoch,
                    k: PtrKind::Move,
                    x: cur.x,
                    y: cur.y,
                    id: None,
                    sel: None,
                    label: None,
                    hover: Some(cur.hover.clone()),
                    focus: cur.focus,
                    fv: None,
                    tx: None,
                    ty: None,
                    loc: None,
                    extra: Default::default(),
                }),
            ));
        }
        let now = Instant::now();
        let mut l = c.lanes.lock().unwrap();
        // One keyframe at the head seq, whole (see `publish`).
        // Its stylesheet texts were all published before: their assets are in the store.
        let mut texts = SheetTexts::default();
        {
            let part = on_the_wire(std::slice::from_ref(&kf), &mut texts, |text| {
                Some(DcastArchive::asset_hash(text.as_bytes())).filter(|h| self.assets.contains_key(h))
            });
            let json = serde_json::to_string(&part[0]).unwrap_or_default();
            let (needs, missing) = self.needs(&json, &part);
            l.uses(&needs);
            self.font_notices(&mut l, Some(&needs));
            self.queue_assets(&mut l, &needs);
            let bytes = Bytes::from(frame::encode_json_bytes(frame::KF, self.seq, json.as_bytes()));
            l.frame_bytes += bytes.len();
            l.frames.push_back(Out { bytes, off: 0, needs, at: now, ack: None, doc: false });
            if !missing.is_empty() {
                let bytes = self.missing_frame(&missing);
                l.frame_bytes += bytes.len();
                l.frames.push_back(Out { bytes, off: 0, needs: Vec::new(), at: now, ack: None, doc: false });
            }
        }
        if !extra.is_empty() {
            let json = serde_json::to_string(&extra).unwrap_or_default();
            let (needs, _) = self.needs(&json, &extra);
            l.uses(&needs);
            self.queue_assets(&mut l, &needs);
            let bytes = Bytes::from(frame::encode_json_bytes(frame::EVENTS, self.seq, json.as_bytes()));
            l.frame_bytes += bytes.len();
            l.frames.push_back(Out { bytes, off: 0, needs, at: now, ack: None, doc: false });
        }
    }

    /// Registers a viewer and queues its `HELLO`. Call [`join`](Self::join) once its opening
    /// `RESUME`/`HAVE` arrived (or did not, in time).
    pub fn connect(&mut self, can_control: bool) -> Arc<Client> {
        let id = self.next_client;
        self.next_client += 1;
        let c = Arc::new(Client::new(id, can_control, self.media_rate.clone()));
        c.push_urgent(frame::encode_json(frame::HELLO, self.seq, &self.hello(&c)));
        self.clients.insert(id, c.clone());
        self.stats.clients = self.clients.len();
        c
    }

    fn hello(&self, c: &Client) -> serde_json::Value {
        let meta = self.state.as_ref().map(|vd| {
            json!({ "url": vd.url, "title": vd.title, "viewport": vd.vp, "colorScheme": vd.color_scheme })
        });
        json!({
            "v": 1,
            "meta": meta,
            "serverTime": wall_ms(),
            "seqHead": self.seq,
            "t0": self.t0,
            "clientId": c.id,
            "canControl": c.can_control,
            "controller": self.controller,
        })
    }

    /// Late join or resume: the frames after `lastSeq` if the ring still has them, otherwise
    /// the current state as a keyframe; then the live tail.
    pub fn join(&mut self, c: &Arc<Client>, resume: Resume) {
        c.have(resume.have);
        c.joined.store(true, Ordering::Release);
        let first = self.ring.front().map(|e| e.seq);
        match resume.last_seq {
            Some(s) if s == self.seq => {}
            Some(s) if s < self.seq && first.is_some_and(|f| f <= s + 1) => {
                let mut l = c.lanes.lock().unwrap();
                for e in self.ring.iter().filter(|e| e.seq > s) {
                    self.queue_assets(&mut l, &e.needs);
                    l.frame_bytes += e.bytes.len();
                    l.frames.push_back(Out {
                        bytes: e.bytes.clone(),
                        off: 0,
                        needs: e.needs.clone(),
                        at: Instant::now(),
                        ack: None,
                        doc: false,
                    });
                }
                // Each track's pictures from its last key frame on (sound is not replayed).
                for m in self.media_ring.iter().filter(|m| m.track.is_some_and(|(e, _)| Some(e) == self.doc_epoch)) {
                    l.queue_media(MediaOut { at: Instant::now(), ..m.clone() }, self.cfg.max_queue_age);
                }
            }
            _ => self.send_state(c),
        }
        if self.ended {
            self.queue_end(c, self.last_t);
        }
        if self.dialog.is_some() {
            c.push_urgent(self.dialog_frame());
        }
        c.notify.notify_one();
    }

    /// The page's JS dialog opened, changed or closed (`None`): every viewer is told.
    pub fn set_dialog(&mut self, dialog: Option<serde_json::Value>) {
        if self.dialog == dialog {
            return;
        }
        self.dialog = dialog;
        let f = self.dialog_frame();
        for c in self.clients.values().filter(|c| c.is_joined()) {
            c.push_urgent(f.clone());
        }
    }

    fn dialog_frame(&self) -> Vec<u8> {
        frame::encode_json(frame::DIALOG, self.seq, &json!({ "dialog": self.dialog }))
    }

    /// Removes a viewer; returns true if it held control (now released).
    pub fn disconnect(&mut self, id: u64) -> bool {
        if let Some(c) = self.clients.remove(&id) {
            c.close();
        }
        self.stats.clients = self.clients.len();
        if self.controller == Some(id) {
            self.controller = None;
            self.broadcast_control();
            return true;
        }
        false
    }

    /// The recording stopped: viewers get `END` after what is queued, then the socket closes.
    pub fn end(&mut self, duration_ms: u64) {
        self.ended = true;
        self.last_t = self.last_t.max(duration_ms);
        let clients: Vec<Arc<Client>> = self.clients.values().filter(|c| c.is_joined()).cloned().collect();
        for c in clients {
            self.queue_end(&c, duration_ms);
        }
    }

    fn queue_end(&self, c: &Client, duration_ms: u64) {
        let mut l = c.lanes.lock().unwrap();
        if l.behind {
            // `catch_up` queues END after the state.
            return;
        }
        let bytes = Bytes::from(frame::encode_json(frame::END, self.seq, &json!({ "durationMs": duration_ms })));
        l.frame_bytes += bytes.len();
        l.frames.push_back(Out {
            bytes,
            off: 0,
            needs: Vec::new(),
            at: Instant::now(),
            ack: None,
            doc: false,
        });
        l.closing = true;
        drop(l);
        c.notify.notify_one();
    }

    /// Server wall-clock ms at timeline `t = 0`.
    pub fn t0(&self) -> Option<f64> {
        self.t0
    }

    pub fn ended(&self) -> bool {
        self.ended
    }

    pub fn controller(&self) -> Option<u64> {
        self.controller
    }

    /// Single controller: granted if nobody holds control and the viewer has the scope.
    pub fn request_control(&mut self, id: u64) -> ControlChange {
        let allowed = self.clients.get(&id).is_some_and(|c| c.can_control);
        match self.controller {
            _ if !allowed => ControlChange::Denied,
            Some(h) if h == id => ControlChange::Unchanged,
            // The most recent viewer who asks takes control (a person at the keyboard); the
            // previous holder is told and drops its predictions with its acks.
            Some(_) | None => {
                self.controller = Some(id);
                self.broadcast_control();
                ControlChange::Granted
            }
        }
    }

    /// Returns true if `id` held control.
    pub fn release_control(&mut self, id: u64) -> bool {
        if self.controller != Some(id) {
            return false;
        }
        self.controller = None;
        self.broadcast_control();
        true
    }

    fn control_frame(&self, id: u64) -> Vec<u8> {
        frame::encode_json(
            frame::CONTROL_GRANT,
            self.seq,
            &json!({ "holder": self.controller, "you": self.controller == Some(id) }),
        )
    }

    fn broadcast_control(&self) {
        for c in self.clients.values() {
            c.push_urgent(self.control_frame(c.id));
        }
    }

    pub fn stats(&self) -> HubStats {
        HubStats {
            seq: self.seq,
            clients: self.clients.len(),
            ring_frames: self.ring.len(),
            assets: self.assets.len(),
            ..self.stats.clone()
        }
    }

    /// The seq of the last published frame.
    pub fn seq(&self) -> u32 {
        self.seq
    }

    /// Head seq and the state after it (what a viewer at that seq must show).
    pub fn head(&self) -> (u32, Option<FrameSnapshot>) {
        (self.seq, self.state.as_ref().map(|vd| vd.to_frame_snapshot()))
    }
}

/// The events that turn `vd` into the keyframe `kf` of the same document, if applying them
/// reproduces the keyframe's state exactly (checked); `None` means "send the keyframe".
fn kf_as_diff(vd: &VirtualDom, t: u64, kf: &KfEvent) -> Option<Vec<DcastEvent>> {
    if kf.epoch != vd.epoch {
        return None;
    }
    let epoch = kf.epoch;
    // A transition that has ended is not state (the engine's keyframes leave those out), and no
    // event removes one: compare without them.
    let mut vd = vd.clone();
    vd.trans.retain(|_, tr| tr.t + tr.delay + tr.d > t as f64);
    let old = vd.to_frame_snapshot();
    // Both sides in the state's normal form (defaults filled in the same way).
    let new = VirtualDom::from_frame(epoch, &kf.frame).to_frame_snapshot();
    if crate::trace_on() {
        let differ: Vec<&str> = [
            ("root", old.tree.id() != new.tree.id()),
            ("url", old.url != new.url),
            ("title", old.title != new.title),
            ("vp", old.vp != new.vp),
            ("scheme", old.color_scheme != new.color_scheme),
            ("sheets", old.sheets != new.sheets),
            ("adopted", old.adopted_sheets != new.adopted_sheets),
            ("scrollbar", old.scrollbar != new.scrollbar),
            ("scrollbars", old.scrollbars != new.scrollbars),
            ("opaque", old.opaque != new.opaque),
        ]
        .iter()
        .filter(|d| d.1)
        .map(|d| d.0)
        .collect();
        crate::trace(json!({ "ev": "kfdiff", "t": wall_ms(), "differ": differ }));
    }
    // Another document root is another document, whatever the epoch says: never a diff.
    if old.tree.id() != new.tree.id()
        || old.url != new.url
        || old.title != new.title
        || old.vp != new.vp
        || old.color_scheme != new.color_scheme
        || old.sheets != new.sheets
        || old.adopted_sheets != new.adopted_sheets
        || old.scrollbar != new.scrollbar
        || old.scrollbars != new.scrollbars
        || old.opaque != new.opaque
    {
        return None;
    }
    let mut evs = Vec::new();
    let mut m = diff_trees(&old.tree, &new.tree, epoch);
    if old.top_layer != new.top_layer {
        m.top = Some(new.top_layer.clone());
    }
    // Engine state that rides on mutations: changed and dropped entries.
    for &(id, w, h) in &new.sizes {
        if !old.sizes.contains(&(id, w, h)) {
            m.size.push((id, Some((w, h))));
        }
    }
    for &(id, _, _) in &old.sizes {
        if !new.sizes.iter().any(|s| s.0 == id) {
            m.size.push((id, None));
        }
    }
    for (id, name, start, rate) in &new.anims {
        if !old.anims.iter().any(|a| a.0 == *id && a.1 == *name && a.2 == *start && a.3 == *rate) {
            m.anim.push((*id, name.clone(), Some((*start, *rate))));
        }
    }
    for (id, name, _, _) in &old.anims {
        if !new.anims.iter().any(|a| a.0 == *id && a.1 == *name) {
            m.anim.push((*id, name.clone(), None));
        }
    }
    m.tr.extend(new.trans.iter().filter(|tr| !old.trans.contains(tr)).cloned());
    m.vstyle.extend(new.vstyle.iter().filter(|v| !old.vstyle.contains(v)).cloned());
    if !m.is_empty() {
        evs.push(DcastEvent::new(t, EventPayload::Mut(m)));
    }
    for i in &new.inputs {
        if old.inputs.iter().find(|o| o.id == i.id) != Some(i) {
            evs.push(DcastEvent::new(t, EventPayload::Inp(InpEvent { epoch, id: i.id, val: i.val.clone(), chk: i.chk, sel: i.sel, extra: Default::default() })));
        }
    }
    if old.scroll != new.scroll {
        evs.push(DcastEvent::new(t, EventPayload::Scr(ScrEvent { epoch, id: 0, x: new.scroll[0], y: new.scroll[1], extra: Default::default() })));
    }
    let mut probe = vd;
    for e in &evs {
        probe.apply_event(e);
    }
    (probe.to_frame_snapshot() == new).then_some(evs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{decode, decode_asset, decode_json};
    use crate::publish::tests::{el, frame as mk_frame, kf};
    use domcast_format::{DomNode, MutAdd, MutEvent};

    fn drain_with(c: &Client, hub: Option<&Hub>) -> Vec<(u8, u32, Vec<u8>)> {
        let mut out = Vec::new();
        loop {
            match c.poll_next() {
                Poll::Send(b) => {
                    let (ty, seq, p) = decode(&b).unwrap();
                    out.push((ty, seq, p.to_vec()));
                }
                Poll::NeedState => hub.expect("caught up").catch_up(c),
                Poll::Close | Poll::Idle => return out,
            }
        }
    }

    fn drain(c: &Client) -> Vec<(u8, u32, Vec<u8>)> {
        drain_with(c, None)
    }

    fn types(f: &[(u8, u32, Vec<u8>)]) -> Vec<u8> {
        f.iter().map(|x| x.0).collect()
    }

    fn page(img: &str) -> DomNode {
        el(1, "html", &[], vec![el(2, "body", &[], vec![el(3, "img", &[("src", img)], vec![])])])
    }

    fn mutation(t: u64, id: u32, text: &str) -> DcastEvent {
        let add = MutAdd { p: 2, prev: None, n: el(id, "p", &[], vec![DomNode::text(id + 1, text)]), extra: Default::default() };
        DcastEvent::new(t, EventPayload::Mut(MutEvent { epoch: 1, add: vec![add], ..Default::default() }))
    }

    fn joined_hub() -> (Hub, Arc<Client>) {
        let mut hub = Hub::new(HubConfig::default());
        let c = hub.connect(false);
        hub.join(&c, Resume::default());
        (hub, c)
    }

    fn tile(t: u64, id: u32, a: &str, key: bool) -> DcastEvent {
        let tile = domcast_format::TileEvent { epoch: 1, id, w: 2, h: 2, css_box: key.then_some([1.0, 1.0]), a: Some(a.into()), key, codec: key.then(|| "vp09.00.10.08.01.06.06.06.00".into()), drm: false, snd: false, extra: Default::default() };
        DcastEvent::new(t, EventPayload::Tile(tile))
    }

    fn aud(t: u64, a: &str) -> DcastEvent {
        DcastEvent::new(t, EventPayload::Aud(domcast_format::AudEvent { a: a.into(), codec: "opus".into(), sr: 48000, ch: 2, d: 60, f: 20, extra: Default::default() }))
    }

    /// Video frames and sound are a real-time lane: after the state frames, before every other
    /// asset (sound first), and a track's key frame drops its queued older frames.
    #[test]
    fn media_goes_before_assets_sound_first_and_a_key_frame_supersedes_queued_frames() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        hub.add_asset("00000000000000aa".into(), "image/png".into(), vec![7; 10]);
        hub.publish(&[kf(0, mk_frame(page("dcast://a/00000000000000aa"), vec![], vec![]))]);
        for (i, h) in ["00000000000000b1", "00000000000000b2", "00000000000000b3", "00000000000000c1"].iter().enumerate() {
            let mime = if h.starts_with("00000000000000c") { "audio/x-dcast-opus" } else { "video/x-dcast-tile" };
            hub.add_asset((*h).into(), mime.into(), vec![i as u8; 8]);
        }
        hub.publish(&[tile(10, 5, "00000000000000b1", true), tile(20, 5, "00000000000000b2", false)]);
        hub.publish(&[aud(25, "00000000000000c1")]);
        // A new key frame of node 5: b1 and b2 (not started) are obsolete.
        hub.publish(&[tile(30, 5, "00000000000000b3", true)]);
        let got = drain(&c);
        let assets: Vec<String> = got.iter().filter(|f| f.0 == frame::ASSET).map(|f| decode_asset(&f.2).unwrap().0.hash).collect();
        assert_eq!(assets, vec!["00000000000000c1", "00000000000000b3", "00000000000000aa"]);
    }

    /// A page keyframe on its way never holds sound, and pictures take turns with its pieces:
    /// both are outside the state's sequence.
    #[test]
    fn sound_and_pictures_overtake_a_large_state_frame() {
        let (mut hub, c) = joined_hub();
        hub.publish(&[kf(0, mk_frame(page("x.png"), vec![], vec![]))]);
        drain(&c);
        hub.publish(&[mutation(5, 10, &noise(200 * 1024))]);
        for (h, mime) in [("00000000000000b1", "video/x-dcast-tile"), ("00000000000000c1", "audio/x-dcast-opus")] {
            hub.add_asset(h.into(), mime.into(), vec![3; 8]);
        }
        hub.publish(&[tile(10, 5, "00000000000000b1", true), aud(12, "00000000000000c1")]);
        let got = drain(&c);
        let at = |h: &str| got.iter().position(|f| f.0 == frame::ASSET && decode_asset(&f.2).unwrap().0.hash == h).unwrap();
        let last_part = got.iter().rposition(|f| f.0 == frame::FRAME_PART).unwrap();
        assert_eq!(types(&got[..2]), [frame::MEDIA, frame::ASSET], "sound first");
        assert_eq!(at("00000000000000c1"), 1);
        assert!(at("00000000000000b1") < 6 && last_part > 10, "the picture waits for a piece at most: {:?}", types(&got));
        assert!(got.iter().filter(|f| f.0 == frame::MEDIA).all(|f| f.1 == hub.seq()), "no seq of their own");
    }

    /// Pictures that wait for the link stop the encoders before any is dropped (fewer frames,
    /// not a broken track), and start them again once they have gone.
    #[test]
    fn a_backed_up_picture_lane_holds_the_encoders_until_it_drains() {
        let (mut hub, c) = joined_hub();
        hub.publish(&[kf(0, mk_frame(page("x.png"), vec![], vec![]))]);
        drain(&c);
        c.got(0); // paced from here: nothing more is acknowledged
        hub.add_asset("00000000000000b0".into(), "video/x-dcast-tile".into(), vec![1; 64 * 1024]);
        hub.publish(&[tile(10, 5, "00000000000000b0", true)]);
        drain(&c);
        let budget = hub.media_budget();
        assert!(budget.load(Ordering::Relaxed) > 0);
        for i in 1..=2u64 {
            let h = format!("00000000000000b{i}");
            hub.add_asset(h.clone(), "video/x-dcast-tile".into(), vec![1; 100]);
            hub.publish(&[tile(10 + i, 5, &h, false)]);
            std::thread::sleep(Duration::from_millis(60));
        }
        hub.add_asset("00000000000000b3".into(), "video/x-dcast-tile".into(), vec![1; 100]);
        hub.publish(&[tile(13, 5, "00000000000000b3", false)]);
        assert_eq!(budget.load(Ordering::Relaxed), 0, "the lane is backed up");
        let mut got = Vec::new();
        for _ in 0..30 {
            let written = c.lanes.lock().unwrap().pacer.written() as usize;
            c.got(written);
            got.extend(drain(&c));
        }
        assert_eq!(got.iter().filter(|f| f.0 == frame::MEDIA).count(), 4, "no frame was dropped");
        assert!(budget.load(Ordering::Relaxed) > 0, "released");
    }

    /// The pictures' budget follows the measured link both ways: a slow link bounds its growth,
    /// a fast one lets it grow, and a lane that backs up cuts it under what the link delivers.
    #[test]
    fn the_media_budget_follows_the_measured_link() {
        for (kbs, grows) in [(60.0, false), (4000.0, true)] {
            let (hub, c) = joined_hub();
            // Two round trips of 100 ms at `kbs`.
            {
                let mut l = c.lanes.lock().unwrap();
                let bytes = (kbs * 102.4) as usize;
                l.pacer.on_got(0, 0.0);
                for i in 0..4u64 {
                    l.pacer.on_write(bytes, i as f64 * 100.0);
                    let sent = l.pacer.written();
                    l.pacer.on_got(sent, i as f64 * 100.0 + 100.0);
                }
            }
            let rate = c.media_signal(true).0;
            assert!(rate > 0.0);
            hub.media_rate.set(500_000);
            let mut last = 0;
            for _ in 0..60 {
                c.lanes.lock().unwrap().media_sent = 10_000_000; // it used all it may
                hub.media_budget_at.store(0, Ordering::Relaxed);
                hub.update_media_budget();
                last = hub.media_budget().load(Ordering::Relaxed);
            }
            let most = (1.25 * rate * 8.0) as u64;
            if grows {
                assert!(last > 5_000_000 && last <= MEDIA_BUDGET_MAX.min(most.max(500_000)), "{kbs} KB/s: {last}");
            } else {
                assert!(last <= most.max(500_000) + 1, "{kbs} KB/s: {last} of {most}");
            }
            c.lanes.lock().unwrap().media_waited = 1000.0;
            hub.update_media_budget();
            let cut = hub.media_budget().load(Ordering::Relaxed) as f64;
            assert!(cut <= rate * 8.0 * 0.85 + 1.0, "{kbs} KB/s: cut to {cut}, the link has {}", rate * 8.0);
        }
    }

    /// A delta frame whose references were dropped is not sent: the track resumes at a key.
    #[test]
    fn after_a_drop_a_track_resumes_at_its_next_key_frame() {
        let mut l = Lanes::default();
        let m = |h: &str, key: bool| MediaOut { event: Bytes::new(), a: Asset::new(h.into(), "video/x-dcast-tile".into(), vec![1]), track: Some((1, 5)), key, at: Instant::now() };
        let age = Duration::from_millis(20);
        l.queue_media(m("a", false), age);
        assert!(l.media.is_empty(), "no key yet");
        l.queue_media(m("b", true), age);
        std::thread::sleep(age * 2);
        l.queue_media(m("c", false), age);
        l.queue_media(m("d", false), age);
        assert!(l.media.is_empty(), "b was too old: c and d need it");
        l.queue_media(m("e", true), age);
        l.queue_media(m("f", false), age);
        assert_eq!(l.media.iter().map(|m| m.a.hash.as_str()).collect::<Vec<_>>(), ["e", "f"]);
    }

    /// A new document supersedes the old one's pixel tracks too: their queued frames never go
    /// after its keyframe. Sound is the tab's: it goes on.
    #[test]
    fn a_new_document_drops_the_old_documents_queued_tile_frames() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        let (img, img2) = ("00000000000000a1", "00000000000000a2");
        hub.add_asset(img.into(), "image/png".into(), vec![1; 10]);
        hub.add_asset(img2.into(), "image/png".into(), vec![2; 10]);
        hub.publish(&[doc_kf(0, 1, img, 10)]);
        drain(&c);
        for (h, mime) in [("00000000000000b1", "video/x-dcast-tile"), ("00000000000000b2", "video/x-dcast-tile"), ("00000000000000c1", "audio/x-dcast-opus"), ("00000000000000d1", "video/x-dcast-tile")] {
            hub.add_asset(h.into(), mime.into(), vec![3; 8]);
        }
        hub.publish(&[tile(10, 5, "00000000000000b1", true), tile(20, 5, "00000000000000b2", false), aud(25, "00000000000000c1")]);
        hub.publish(&[doc_kf(100, 2, img2, 10)]);
        let mut new_tile = tile(110, 5, "00000000000000d1", true);
        if let EventPayload::Tile(t) = &mut new_tile.payload {
            t.epoch = 2;
        }
        hub.publish(&[new_tile]);
        let assets = asset_order(&drain(&c));
        assert!(!assets.iter().any(|h| h.starts_with("00000000000000b")), "old document's tile frames dropped: {assets:?}");
        assert!(assets.contains(&"00000000000000c1".to_string()) && assets.contains(&"00000000000000d1".to_string()), "sound and the new document's frames go: {assets:?}");
    }

    /// The same media bytes (silence, a still picture) come again and again: each time they
    /// are sent again, and a hub keeps them while they are still being used.
    #[test]
    fn repeated_media_bytes_are_sent_each_time() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        hub.publish(&[kf(0, mk_frame(page("x.png"), vec![], vec![]))]);
        hub.add_asset("00000000000000c0".into(), "audio/x-dcast-opus".into(), vec![0; 8]);
        hub.publish(&[aud(10, "00000000000000c0")]);
        hub.add_asset("00000000000000c0".into(), "audio/x-dcast-opus".into(), vec![0; 8]);
        hub.publish(&[aud(70, "00000000000000c0")]);
        let n = drain(&c).iter().filter(|f| f.0 == frame::ASSET).count();
        assert_eq!(n, 2);
    }

    #[test]
    fn live_tail_frames_go_first_and_their_assets_follow() {
        let (mut hub, c) = joined_hub();
        assert_eq!(types(&drain(&c)), vec![frame::HELLO]);
        hub.add_asset("00000000000000aa".into(), "image/png".into(), vec![7; 10]);
        hub.publish(&[kf(0, mk_frame(page("dcast://a/00000000000000aa"), vec![], vec![]))]);
        hub.publish(&[mutation(5, 10, "a"), mutation(6, 12, "b")]);
        let got = drain(&c);
        assert_eq!(types(&got), vec![frame::KF, frame::EVENTS, frame::ASSET]);
        assert_eq!((got[0].1, got[1].1), (1, 2));
        let evs: Vec<DcastEvent> = decode_json(&got[1].2).unwrap();
        assert_eq!(evs.len(), 2, "a run of events is one EVENTS frame");
        // A second reference to the same asset does not resend it. A refresh keyframe of the
        // same document reaches connected viewers as the diff that reproduces it.
        hub.publish(&[mutation(7, 14, "c")]);
        hub.publish(&[kf(8, mk_frame(page("dcast://a/00000000000000aa"), vec![], vec![]))]);
        assert_eq!(types(&drain(&c)), vec![frame::EVENTS, frame::EVENTS]);
        assert_eq!((hub.stats().kf_as_diff, hub.stats().kf_kept), (1, 0));
        assert_eq!(hub.head().1.unwrap().tree, mk_frame(page("dcast://a/00000000000000aa"), vec![], vec![]).tree, "state equals the keyframe");
    }

    #[test]
    fn a_refresh_keyframe_is_a_diff_whatever_engine_state_changed() {
        // The state holds what mutations carried: a transition (a focus ring, 150 ms), an
        // animation and a box size. The engine's next keyframe of the same document no longer has
        // the ended transition or the stopped animation, and has a new size: still a diff, so
        // the viewer's replica (focus, caret, typed text) is updated in place.
        let (mut hub, c) = joined_hub();
        hub.publish(&[kf(0, mk_frame(page(""), vec![], vec![]))]);
        let tr = domcast_format::Transition { id: 3, p: "boxShadow".into(), t: 10.0, d: 150.0, delay: 0.0, e: String::new(), from: "a".into(), to: "b".into(), span: None, extra: Default::default() };
        let m = MutEvent { epoch: 1, tr: vec![tr], anim: vec![(2, "spin".into(), Some((0.0, 1.0)))], size: vec![(2, Some((10.0, 20.0)))], ..Default::default() };
        hub.publish(&[DcastEvent::new(10, EventPayload::Mut(m))]);
        drain(&c);
        let mut f = mk_frame(page(""), vec![], vec![]);
        f.sizes = vec![(2, 30.0, 40.0)];
        hub.publish(&[kf(5000, f)]);
        assert_eq!(types(&drain(&c)), vec![frame::EVENTS]);
        assert_eq!((hub.stats().kf_as_diff, hub.stats().kf_kept), (1, 0));
        // A transition still running at the keyframe is state: dropping it needs the keyframe.
        let tr = domcast_format::Transition { id: 3, p: "color".into(), t: 5000.0, d: 10_000.0, delay: 0.0, e: String::new(), from: "a".into(), to: "b".into(), span: None, extra: Default::default() };
        hub.publish(&[DcastEvent::new(5001, EventPayload::Mut(MutEvent { epoch: 1, tr: vec![tr], ..Default::default() }))]);
        drain(&c);
        let mut f = mk_frame(page(""), vec![], vec![]);
        f.sizes = vec![(2, 30.0, 40.0)];
        hub.publish(&[kf(6000, f)]);
        assert_eq!(types(&drain(&c)), vec![frame::KF]);
        assert_eq!(hub.stats().kf_kept, 1);
    }

    #[test]
    fn a_large_keyframe_is_one_frame_never_a_partial_state() {
        // 400 paragraphs of 300 bytes (120 KB): sent in paced pieces, applied once whole. Its first
        // part alone (e.g. a page's header, its body still to come) is a state the page never
        // painted: on GitHub the replica showed ~100 characters of a 10,000 character page.
        let big = |epoch_text: &str| {
            let kids = (0..400u32).map(|i| el(10 + 2 * i, "p", &[], vec![DomNode::text(11 + 2 * i, epoch_text.repeat(300))])).collect();
            el(1, "html", &[], vec![el(2, "body", &[], kids)])
        };
        let (mut hub, c) = joined_hub();
        hub.publish(&[kf(0, mk_frame(big("a"), vec![], vec![]))]);
        let first = types(&drain(&c));
        assert_eq!(first.iter().filter(|t| **t == frame::KF).count(), 1, "{first:?}");
        assert!(!first.contains(&frame::EVENTS), "no part of the page after it: {first:?}");
        // Same document, a change no diff can say (the title): one whole keyframe.
        let mut f = mk_frame(big("a"), vec![], vec![]);
        f.title = "other".into();
        hub.publish(&[kf(5000, f)]);
        assert_eq!(types(&drain(&c)), vec![frame::KF]);
    }

    #[test]
    fn a_js_dialog_reaches_every_viewer_on_change_and_on_join() {
        let (mut hub, a) = joined_hub();
        drain(&a);
        let d = json!({ "type": "confirm", "message": "Delete?", "default": "" });
        hub.set_dialog(Some(d.clone()));
        hub.set_dialog(Some(d.clone())); // unchanged: not sent again
        let got = drain(&a);
        assert_eq!(types(&got), vec![frame::DIALOG]);
        assert_eq!(decode_json::<serde_json::Value>(&got[0].2).unwrap()["dialog"], d);
        let b = hub.connect(false);
        hub.join(&b, Resume::default());
        assert!(types(&drain(&b)).contains(&frame::DIALOG), "a viewer that joins sees the open dialog");
        hub.set_dialog(None);
        let got = drain(&a);
        assert_eq!(decode_json::<serde_json::Value>(&got[0].2).unwrap()["dialog"], serde_json::Value::Null);
    }

    #[test]
    fn a_keyframe_with_another_document_root_is_never_a_diff() {
        // A keyframe of the same epoch whose tree is another document (another root id): sent
        // as a keyframe, never as adds under the old document (which no replica can apply).
        let (mut hub, c) = joined_hub();
        hub.publish(&[kf(0, mk_frame(page(""), vec![], vec![]))]);
        drain(&c);
        let other = el(20, "html", &[], vec![el(21, "body", &[], vec![])]);
        hub.publish(&[kf(100, mk_frame(other, vec![], vec![]))]);
        assert_eq!(types(&drain(&c)), vec![frame::KF]);
        assert_eq!(hub.stats().kf_as_diff, 0);
    }

    #[test]
    fn late_join_gets_the_state_at_head_and_skips_assets_it_has() {
        let mut hub = Hub::new(HubConfig::default());
        hub.add_asset("00000000000000aa".into(), "image/png".into(), vec![7; 10]);
        hub.publish(&[kf(0, mk_frame(page("dcast://a/00000000000000aa"), vec![], vec![]))]);
        for i in 0..20 {
            hub.publish(&[mutation(10 + i, 100 + 2 * i as u32, "x")]);
        }
        let (head, state) = hub.head();
        assert_eq!(head, 21);
        let c = hub.connect(false);
        hub.join(&c, Resume { last_seq: None, have: vec!["00000000000000aa".into()] });
        let got = drain(&c);
        assert_eq!(types(&got), vec![frame::HELLO, frame::KF], "no ASSET: the viewer has it");
        let hello: serde_json::Value = decode_json(&got[0].2).unwrap();
        assert_eq!(hello["seqHead"], 21);
        assert_eq!(got[1].1, 21, "the join keyframe carries the head seq");
        let kf_ev: DcastEvent = decode_json(&got[1].2).unwrap();
        let EventPayload::Kf(k) = kf_ev.payload else { panic!() };
        assert_eq!(k.frame.tree, state.unwrap().tree);
        assert_eq!(kf_ev.t, 29);

        // Without HAVE the asset follows the keyframe.
        let c2 = hub.connect(false);
        hub.join(&c2, Resume::default());
        assert_eq!(types(&drain(&c2)), vec![frame::HELLO, frame::KF, frame::ASSET]);
    }

    #[test]
    fn resume_replays_the_gap_from_the_ring_or_falls_back_to_a_keyframe() {
        let mut hub = Hub::new(HubConfig::default());
        hub.publish(&[kf(0, mk_frame(page(""), vec![], vec![]))]);
        for i in 0..5 {
            hub.publish(&[mutation(10 + i, 100 + 2 * i as u32, "x")]);
        }
        let c = hub.connect(false);
        hub.join(&c, Resume { last_seq: Some(3), have: vec![] });
        let got = drain(&c);
        assert_eq!(types(&got), vec![frame::HELLO, frame::EVENTS, frame::EVENTS, frame::EVENTS]);
        assert_eq!(got.iter().skip(1).map(|f| f.1).collect::<Vec<_>>(), vec![4, 5, 6]);

        let up_to_date = hub.connect(false);
        hub.join(&up_to_date, Resume { last_seq: Some(6), have: vec![] });
        assert_eq!(types(&drain(&up_to_date)), vec![frame::HELLO]);

        // Frames older than the ring window are gone: a fresh keyframe instead.
        let mut short = Hub::new(HubConfig { ring: Duration::ZERO, ..Default::default() });
        short.publish(&[kf(0, mk_frame(page(""), vec![], vec![]))]);
        std::thread::sleep(Duration::from_millis(2));
        short.publish(&[mutation(5, 10, "a")]);
        std::thread::sleep(Duration::from_millis(2));
        short.publish(&[mutation(6, 12, "b")]);
        let c = short.connect(false);
        short.join(&c, Resume { last_seq: Some(1), have: vec![] });
        let got = drain(&c);
        assert_eq!(types(&got), vec![frame::HELLO, frame::KF]);
        assert_eq!(got[1].1, 3);
    }

    #[test]
    fn slow_viewer_gets_a_fresh_keyframe_not_an_unbounded_queue() {
        let mut hub = Hub::new(HubConfig { max_queue_bytes: 2_000, ..Default::default() });
        let c = hub.connect(false);
        hub.join(&c, Resume::default());
        hub.publish(&[kf(0, mk_frame(page(""), vec![], vec![]))]);
        // The viewer never reads; publish far more than the limit.
        for i in 0..200 {
            hub.publish(&[mutation(10 + i, 1000 + 2 * i as u32, "some text that takes space")]);
        }
        assert!(hub.stats().resets >= 1);
        assert!(c.queued_bytes() <= 2_000, "queue stays bounded: {}", c.queued_bytes());
        let got = drain_with(&c, Some(&hub));
        let kfs: Vec<_> = got.iter().filter(|f| f.0 == frame::KF).collect();
        let last_kf = kfs.last().unwrap();
        // Replaying what was queued after the reset reproduces the head state exactly.
        let mut vd: Option<VirtualDom> = None;
        for f in got.iter().skip_while(|f| !std::ptr::eq(*f, *last_kf)) {
            match f.0 {
                frame::KF => {
                    let e: DcastEvent = decode_json(&f.2).unwrap();
                    let EventPayload::Kf(k) = &e.payload else { panic!() };
                    vd = Some(VirtualDom::from_frame(k.epoch, &k.frame));
                }
                frame::EVENTS => {
                    for e in decode_json::<Vec<DcastEvent>>(&f.2).unwrap() {
                        vd.as_mut().unwrap().apply_event(&e);
                    }
                }
                _ => {}
            }
        }
        assert_eq!(vd.unwrap().to_frame_snapshot().tree, hub.head().1.unwrap().tree);
        assert_eq!(got.last().unwrap().1, hub.stats().seq);
    }

    #[test]
    fn large_assets_are_chunked_and_frames_never_wait_for_them() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        hub.publish(&[kf(0, mk_frame(page(""), vec![], vec![]))]);
        let big = vec![1u8; frame::CHUNK * 3];
        hub.add_asset("00000000000000bb".into(), "video/mp4".into(), big.clone());
        hub.publish(&[DcastEvent::new(
            1,
            EventPayload::Mut(MutEvent { epoch: 1, attr: vec![(3, "src".into(), Some("dcast://a/00000000000000bb".into()))], ..Default::default() }),
        )]);
        // Frames go first and never wait for an asset; chunks follow.
        let Poll::Send(first) = c.poll_next() else { panic!() };
        assert_eq!(first[0], frame::KF);
        let got = drain(&c);
        let t = types(&got);
        assert_eq!(t[0], frame::EVENTS, "the frame first");
        assert!(t[1..].iter().all(|&x| x == frame::ASSET), "then the asset, in pieces");
        let mut total = 0;
        for f in got.iter().filter(|f| f.0 == frame::ASSET) {
            let (h, data) = decode_asset(&f.2).unwrap();
            assert_eq!(h.total, big.len());
            total += data.len();
        }
        assert_eq!(total, big.len());
    }

    #[test]
    fn paced_viewers_keep_a_window_of_asset_bytes_in_flight_and_frames_pass() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        c.got(0);
        hub.publish(&[kf(0, mk_frame(page(""), vec![], vec![]))]);
        let first = drain(&c);
        let mut seen: usize = first.iter().map(|f| f.2.len() + 5).sum();
        c.got(seen);
        let big = vec![1u8; 512 * 1024];
        hub.add_asset("00000000000000cc".into(), "video/mp4".into(), big);
        hub.publish(&[DcastEvent::new(
            1,
            EventPayload::Mut(MutEvent { epoch: 1, attr: vec![(3, "src".into(), Some("dcast://a/00000000000000cc".into()))], ..Default::default() }),
        )]);
        let got = drain(&c);
        let sent: usize = got.iter().filter(|f| f.0 == frame::ASSET).map(|f| decode_asset(&f.2).unwrap().1.len()).sum();
        assert!(sent > 0 && sent <= crate::pace::MIN_CAP as usize, "at startup the cap is {} B: sent {sent}", crate::pace::MIN_CAP);
        assert!(got.iter().any(|f| f.0 == frame::EVENTS), "frames are not held by the cap");
        // A closed cap never holds frames, however many arrive.
        for i in 0..5 {
            hub.publish(&[mutation(2 + i, 50 + 2 * i as u32, "x")]);
        }
        assert_eq!(types(&drain(&c)), vec![frame::EVENTS; 5], "every frame goes while bulk waits");
        // Acks open the cap again.
        seen += got.iter().map(|f| f.2.len() + 5).sum::<usize>() + 5 * 60;
        c.got(seen);
        let more: usize = drain(&c).iter().filter(|f| f.0 == frame::ASSET).map(|f| decode_asset(&f.2).unwrap().1.len()).sum();
        assert!(more > 0, "acknowledged bytes let more go");
    }

    #[test]
    fn single_controller_the_latest_asker_takes_it() {
        let mut hub = Hub::new(HubConfig::default());
        let a = hub.connect(true);
        let b = hub.connect(true);
        let viewer = hub.connect(false);
        assert_eq!(hub.request_control(viewer.id), ControlChange::Denied, "view-only token");
        assert_eq!(hub.request_control(a.id), ControlChange::Granted);
        assert_eq!(hub.request_control(a.id), ControlChange::Unchanged);
        let grants: Vec<serde_json::Value> = drain(&a)
            .into_iter()
            .filter(|f| f.0 == frame::CONTROL_GRANT)
            .map(|f| decode_json(&f.2).unwrap())
            .collect();
        assert_eq!(grants, vec![json!({"holder": a.id, "you": true})]);
        // A person asking later takes it; the previous holder is told.
        assert_eq!(hub.request_control(b.id), ControlChange::Granted);
        assert_eq!(hub.controller(), Some(b.id));
        let to_a: Vec<serde_json::Value> =
            drain(&a).into_iter().filter(|f| f.0 == frame::CONTROL_GRANT).map(|f| decode_json(&f.2).unwrap()).collect();
        assert_eq!(to_a, vec![json!({"holder": b.id, "you": false})]);
        assert!(!hub.release_control(a.id));
        assert!(hub.disconnect(b.id), "disconnect releases control");
        assert_eq!(hub.controller(), None);
    }

    #[test]
    fn a_reset_never_drops_an_ack() {
        let mut hub = Hub::new(HubConfig { max_queue_bytes: 1, ..HubConfig::default() });
        let c = hub.connect(true);
        hub.join(&c, Resume::default());
        hub.publish(&[kf(0, mk_frame(page(""), vec![], vec![]))]);
        drain_with(&c, Some(&hub));
        hub.settled(c.id, 7, 0);
        // The viewer is slow: this read's ACK and frame overflow its queue and are dropped.
        hub.publish_read(1, &[mutation(1, 40, "x")]);
        hub.publish_read(2, &[mutation(2, 42, "y")]);
        let got = drain_with(&c, Some(&hub));
        let acks: Vec<serde_json::Value> = got.iter().filter(|f| f.0 == frame::ACK).map(|f| decode_json(&f.2).unwrap()).collect();
        assert_eq!(acks.last().map(|a| a["s"].clone()), Some(json!(7)), "the catch-up carries the dropped ack: {:?}", types(&got));
        assert_eq!(types(&got).last(), Some(&frame::KF));
    }

    /// Stylesheet text goes on the wire as `text/css` assets (the hashes a file has), first
    /// among bulk bytes: a page's stylesheets block its first paint, its images do not. The
    /// hub's state keeps the text inline; a late joiner's keyframe has the same references.
    #[test]
    fn stylesheet_text_is_sent_as_an_asset_ahead_of_images() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        c.got(0);
        let img = "00000000000000aa";
        hub.add_asset(img.into(), "image/png".into(), vec![7; 300 * 1024]);
        hub.publish(&[kf(0, mk_frame(page(&format!("dcast://a/{img}")), vec![], vec![]))]);
        let css = format!("h1{{color:red}}/*{}*/", "x".repeat(200 * 1024));
        let css_hash = DcastArchive::asset_hash(css.as_bytes());
        let style = MutAdd { p: 2, prev: None, n: el(20, "style", &[], vec![DomNode::text(21, css.clone())]), extra: Default::default() };
        let mut order: Vec<String> = Vec::new();
        let mut acked = 0usize;
        let mut frames = Vec::new();
        let mut step = |c: &Client, order: &mut Vec<String>, frames: &mut Vec<Vec<u8>>| {
            for f in drain(c) {
                acked += f.2.len() + 5;
                if f.0 == frame::ASSET {
                    let (h, _) = decode_asset(&f.2).unwrap();
                    if order.last() != Some(&h.hash) {
                        order.push(h.hash.clone());
                    }
                } else {
                    frames.push(f.2.clone());
                }
            }
            c.got(acked);
        };
        // The page's frame, then (acked: the round trip is measured) the image starts.
        step(&c, &mut order, &mut frames);
        step(&c, &mut order, &mut frames);
        assert_eq!(order, vec![img.to_string()], "the image started");
        hub.publish(&[DcastEvent::new(5, EventPayload::Mut(MutEvent { epoch: 1, add: vec![style], ..Default::default() }))]);
        for _ in 0..400 {
            step(&c, &mut order, &mut frames);
        }
        assert_eq!(order, vec![img.to_string(), css_hash.clone(), img.to_string()], "the stylesheet goes ahead of the rest of the image");
        let sent = String::from_utf8(crate::frame::json_text(frames.last().unwrap()).unwrap()).unwrap();
        assert!(sent.contains(&format!("dcast://a/{css_hash}")) && !sent.contains("color:red"), "the frame references the text");
        let state = serde_json::to_string(&hub.head().1.unwrap()).unwrap();
        assert!(state.contains("h1{color:red}"), "the hub's state keeps the text");
        // A late joiner's keyframe references it too.
        let late = hub.connect(false);
        hub.join(&late, Resume { last_seq: None, have: vec![img.into(), css_hash.clone()] });
        let got = drain(&late);
        let kf_json = String::from_utf8(crate::frame::json_text(&got[1].2).unwrap()).unwrap();
        assert!(kf_json.contains(&format!("dcast://a/{css_hash}")) && !kf_json.contains("color:red"));
    }

    /// A ref the hub cannot back is never waited for: the viewer gets `MISSING` right after
    /// the frame (and for a `WANT` of it).
    #[test]
    fn a_ref_without_its_asset_is_sent_as_missing() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        hub.publish(&[kf(0, mk_frame(page("dcast://a/00000000000000ee"), vec![], vec![]))]);
        let got = drain(&c);
        assert_eq!(types(&got), vec![frame::KF, frame::MISSING]);
        let m: serde_json::Value = decode_json(&got[1].2).unwrap();
        assert_eq!(m["missing"], json!(["00000000000000ee"]));
        let hub = Mutex::new(hub);
        c.want(&hub, &["00000000000000ee".into()], None);
        assert_eq!(types(&drain(&c)), vec![frame::MISSING]);
    }

    /// A frame that uses a stylesheet text needs what that text references (its fonts): they
    /// are queued with the frame, after the stylesheet, before images.
    #[test]
    fn a_stylesheets_fonts_come_with_the_frame_that_uses_it() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        let font = "00000000000000f0";
        hub.add_asset(font.into(), "font/woff2".into(), vec![1; 100]);
        let img = "00000000000000a0";
        hub.add_asset(img.into(), "image/png".into(), vec![2; 100]);
        let css = format!("@font-face{{font-family:X;src:url(dcast://a/{font})}}p{{font-family:X}}");
        let style = el(20, "style", &[], vec![DomNode::text(21, css.clone())]);
        let page = el(1, "html", &[], vec![el(2, "head", &[], vec![style]), el(3, "body", &[], vec![el(4, "img", &[("src", &format!("dcast://a/{img}"))], vec![])])]);
        hub.publish(&[kf(0, mk_frame(page, vec![], vec![]))]);
        let order: Vec<String> = drain(&c).iter().filter(|f| f.0 == frame::ASSET).map(|f| decode_asset(&f.2).unwrap().0.hash).fold(Vec::new(), |mut v, h| {
            if v.last() != Some(&h) {
                v.push(h);
            }
            v
        });
        let css_hash = DcastArchive::asset_hash(css.as_bytes());
        assert_eq!(order, vec![css_hash, font.to_string(), img.to_string()], "stylesheet, its font, then the image");
    }

    /// What the viewer's first paint waits for goes ahead of bulk already on its way: a WANT for
    /// a stylesheet sets aside a part-sent video (it resumes where it was), and a new document
    /// sets aside the old one's (as a browser abandons the old page's loads).
    #[test]
    fn a_part_sent_video_waits_behind_a_wanted_stylesheet_and_a_new_document() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        c.got(0);
        hub.publish(&[kf(0, mk_frame(page(""), vec![], vec![]))]);
        let mut seen: usize = drain(&c).iter().map(|f| f.2.len() + 5).sum();
        c.got(seen);
        let video = "00000000000000cd";
        hub.add_asset(video.into(), "video/mp4".into(), vec![1u8; 1024 * 1024]);
        hub.publish(&[DcastEvent::new(1, EventPayload::Mut(MutEvent { epoch: 1, attr: vec![(3, "src".into(), Some(format!("dcast://a/{video}")))], ..Default::default() }))]);
        let first = drain(&c);
        seen += first.iter().map(|f| f.2.len() + 5).sum::<usize>();
        assert!(first.iter().any(|f| f.0 == frame::ASSET && decode_asset(&f.2).unwrap().0.hash == video), "the video started");
        let css = "00000000000000c3";
        hub.add_asset(css.into(), CSS_MIME.into(), vec![b'p'; 4000]);
        let hub = Mutex::new(hub);
        c.want(&hub, &[css.into(), video.into()], Some(seen as u64));
        c.got(seen);
        let got = drain(&c);
        seen += got.iter().map(|f| f.2.len() + 5).sum::<usize>();
        let order: Vec<String> = got.iter().filter(|f| f.0 == frame::ASSET).map(|f| decode_asset(&f.2).unwrap().0.hash).collect();
        assert_eq!(order.first().map(String::as_str), Some(css), "the stylesheet first: {order:?}");
        // A new document: the old page's video is set aside.
        let next = DcastEvent::new(1, EventPayload::Kf(domcast_format::KfEvent { epoch: 2, frame: mk_frame(page(""), vec![], vec![]), extra: Default::default() }));
        hub.lock().unwrap().publish(&[next]);
        for _ in 0..4 {
            c.got(seen);
            let got = drain(&c);
            seen += got.iter().map(|f| f.2.len() + 5).sum::<usize>();
            assert!(!got.iter().any(|f| f.0 == frame::ASSET && decode_asset(&f.2).unwrap().0.hash == video), "no more of the old page's video");
        }
    }

    /// A WANT is authoritative: an asset the hub already sent is sent again (the viewer lost
    /// it, e.g. it could not decode it); never silence.
    #[test]
    fn a_want_for_an_asset_already_sent_sends_it_again() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        hub.add_asset("00000000000000aa".into(), "image/png".into(), vec![7; 10]);
        hub.publish(&[kf(0, mk_frame(page("dcast://a/00000000000000aa"), vec![], vec![]))]);
        assert_eq!(types(&drain(&c)), vec![frame::KF, frame::ASSET]);
        let hub = Mutex::new(hub);
        c.want(&hub, &["00000000000000aa".into()], Some(1 << 20));
        assert_eq!(types(&drain(&c)), vec![frame::ASSET], "sent again");
    }

    /// A WANT for an asset still on its way (written past what the viewer had received when it
    /// asked) does not send it twice; once the viewer has had it, a WANT sends it again.
    #[test]
    fn a_want_for_an_asset_on_its_way_does_not_send_it_twice() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        hub.add_asset("00000000000000ab".into(), "image/png".into(), vec![7; 10]);
        hub.publish(&[kf(0, mk_frame(page("dcast://a/00000000000000ab"), vec![], vec![]))]);
        let got = drain(&c);
        assert_eq!(types(&got), vec![frame::KF, frame::ASSET]);
        let kf_len = got[0].2.len() as u64 + 5;
        let hub = Mutex::new(hub);
        // The viewer has the keyframe, not yet the asset behind it.
        c.want(&hub, &["00000000000000ab".into()], Some(kf_len));
        assert!(drain(&c).is_empty(), "on its way: not sent again");
        c.want(&hub, &["00000000000000ab".into()], Some(1 << 20));
        assert_eq!(types(&drain(&c)), vec![frame::ASSET], "had it and asks again: sent again");
    }

    /// `n` characters of text that gzip barely shrinks.
    fn noise(n: usize) -> String {
        let mut x = 0x2545_f491_u32;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                char::from(b"abcdefghijklmnopqrstuvwxyz0123456789"[(x % 36) as usize])
            })
            .collect()
    }

    /// A keyframe of document `epoch` whose body has an image `img` and `text` bytes of text.
    fn doc_kf(t: u64, epoch: u32, img: &str, text: usize) -> DcastEvent {
        let tree = el(1, "html", &[], vec![el(2, "body", &[], vec![el(3, "img", &[("src", &format!("dcast://a/{img}"))], vec![]), el(4, "p", &[], vec![DomNode::text(5, noise(text))])])]);
        DcastEvent::new(t, EventPayload::Kf(domcast_format::KfEvent { epoch, frame: mk_frame(tree, vec![], vec![]), extra: Default::default() }))
    }

    /// The assets in the order their pieces were written (one entry per run of pieces).
    fn asset_order(got: &[(u8, u32, Vec<u8>)]) -> Vec<String> {
        got.iter().filter(|f| f.0 == frame::ASSET).map(|f| decode_asset(&f.2).unwrap().0.hash).fold(Vec::new(), |mut v, h| {
            if v.last() != Some(&h) {
                v.push(h);
            }
            v
        })
    }

    /// Principle 1: a new document supersedes everything queued for the old one. Its frames not
    /// sent yet (a part-sent large one too), its queued assets and a WANT for its assets after
    /// the new keyframe never go ahead of the new document; acks still go.
    #[test]
    fn a_new_document_supersedes_what_is_queued_for_the_old_one() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        let (old_img, new_img) = ("00000000000000a1", "00000000000000b1");
        hub.add_asset(old_img.into(), "image/png".into(), vec![1; 200 * 1024]);
        hub.add_asset(new_img.into(), "image/png".into(), vec![2; 1000]);
        hub.publish(&[doc_kf(0, 1, old_img, 10)]);
        drain(&c);
        // The old page keeps changing: a large frame (sent in pieces), small ones, an ack, and
        // its image is queued again (the viewer asked for it).
        hub.publish(&[mutation(5, 10, &noise(64 * 1024))]);
        let Poll::Send(piece) = c.poll_next() else { panic!() };
        assert_eq!(piece[0], frame::FRAME_PART, "the large frame is part-sent");
        hub.settled(c.id, 7, 0);
        hub.publish_read(1, &[mutation(6, 12, "a"), mutation(7, 14, "b")]);
        let hub = Mutex::new(hub);
        c.want(&hub, &[old_img.into()], None);
        let old_seq = hub.lock().unwrap().seq();
        // The new document: the load commits (`nav`, which moves the state's epoch) in one read,
        // after the old page's last mutation; its keyframe comes in the next read.
        let load = domcast_format::NavEvent { epoch: 2, url: "http://site.test/next".into(), title: String::new(), kind: domcast_format::NavKind::Load, extra: Default::default() };
        hub.lock().unwrap().publish_read(2, &[mutation(8, 16, "c"), DcastEvent::new(8, EventPayload::Nav(load))]);
        hub.lock().unwrap().publish_read(3, &[doc_kf(9, 2, new_img, 10)]);
        let got = drain(&c);
        let t = types(&got);
        let kf_at = t.iter().position(|&x| x == frame::KF).expect("the keyframe is a KF frame");
        assert!(got.iter().all(|f| !matches!(f.0, frame::EVENTS | frame::FRAME_PART) || f.1 > old_seq + 1), "nothing of the old document is sent: {t:?}");
        assert!(t[..kf_at].iter().all(|&x| x == frame::ACK), "only the ack goes ahead of the keyframe: {t:?}");
        assert_eq!(asset_order(&got), vec![new_img.to_string()], "the old page's image is not sent");
        // The old page is still shown until the new one's gate opens: its viewer asks for the
        // old image again, and the new document's image too. Only the new one is sent.
        c.want(&hub, &[old_img.into(), new_img.into()], Some(1 << 30));
        assert_eq!(asset_order(&drain(&c)), vec![new_img.to_string()], "nothing for the dead document");
    }

    /// Principle 1 for bulk: a part-sent asset of the old document (a video, a media track, a
    /// pixel tile: all bulk is assets) stops the moment its load commits (the `nav`, before the
    /// new keyframe exists); it resumes where it was only if the new document uses it.
    #[test]
    fn a_dead_documents_part_sent_media_stops_at_the_load() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        let video = "00000000000000e5";
        hub.add_asset(video.into(), "video/mp4".into(), vec![1u8; 1 << 20]);
        hub.publish(&[doc_kf(0, 1, video, 10)]);
        let Poll::Send(_) = c.poll_next() else { panic!() };
        let Poll::Send(piece) = c.poll_next() else { panic!() };
        assert_eq!(piece[0], frame::ASSET, "the video is on its way");
        let load = domcast_format::NavEvent { epoch: 2, url: "http://site.test/next".into(), title: String::new(), kind: domcast_format::NavKind::Load, extra: Default::default() };
        hub.publish_read(1, &[DcastEvent::new(5, EventPayload::Nav(load))]);
        let got = drain(&c);
        assert_eq!(types(&got), vec![frame::EVENTS], "no more of the video after the load commits");
        // The new document shows the same video: it resumes where it was.
        let video2 = "00000000000000e6";
        hub.add_asset(video2.into(), "video/mp4".into(), vec![2u8; 1 << 20]);
        hub.publish_read(2, &[doc_kf(6, 2, video, 10)]);
        let got = drain(&c);
        let first = got.iter().find(|f| f.0 == frame::ASSET).expect("the video resumes");
        assert!(decode_asset(&first.2).unwrap().0.off > 0, "where it was");
        // The next document has another video; the old page (still shown) asks for this one
        // again once the new keyframe exists: nothing is sent for it.
        hub.publish_read(3, &[doc_kf(7, 3, video2, 10)]);
        drain(&c);
        let hub = Mutex::new(hub);
        c.want(&hub, &[video.into()], Some(1 << 30));
        assert!(drain(&c).is_empty(), "nothing for the dead document");
    }

    /// A load that never brings a document (a download, a 204) leaves the page as it was: its
    /// queued bulk stopped at the load, but what it asks for again is sent.
    #[test]
    fn a_load_without_a_new_document_still_answers_the_pages_wants() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        let img = "00000000000000e7";
        hub.add_asset(img.into(), "image/png".into(), vec![1u8; 1000]);
        hub.publish(&[doc_kf(0, 1, img, 10)]);
        drain(&c);
        let load = domcast_format::NavEvent { epoch: 2, url: "http://site.test/file.zip".into(), title: String::new(), kind: domcast_format::NavKind::Load, extra: Default::default() };
        hub.publish_read(1, &[DcastEvent::new(5, EventPayload::Nav(load))]);
        drain(&c);
        let hub = Mutex::new(hub);
        c.want(&hub, &[img.into()], Some(1 << 30));
        assert_eq!(asset_order(&drain(&c)), vec![img.to_string()], "the page's asset is sent");
    }

    /// Principle 2: a new document's keyframe and its render-blocking closure (stylesheet texts,
    /// then the fonts they use) go next, ahead of every other bulk byte. From a state read too:
    /// the keyframe is a `KF` frame of its own, and the read's ack names its last frame.
    #[test]
    fn a_new_documents_keyframe_and_its_stylesheets_and_fonts_go_ahead_of_other_bulk() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        let (old_img, font, img) = ("00000000000000a2", "00000000000000f2", "00000000000000b2");
        hub.add_asset(old_img.into(), "image/png".into(), vec![1; 300 * 1024]);
        hub.add_asset(font.into(), "font/woff2".into(), vec![3; 2000]);
        hub.add_asset(img.into(), "image/png".into(), vec![2; 2000]);
        hub.publish(&[doc_kf(0, 1, old_img, 10)]);
        let Poll::Send(_) = c.poll_next() else { panic!() };
        let Poll::Send(piece) = c.poll_next() else { panic!() };
        assert_eq!(piece[0], frame::ASSET, "the old page's image is on its way");
        let css = format!("@font-face{{font-family:X;src:url(dcast://a/{font})}}p{{font-family:X}}");
        let style = el(20, "style", &[], vec![DomNode::text(21, css.clone())]);
        let tree = el(1, "html", &[], vec![el(2, "head", &[], vec![style]), el(3, "body", &[], vec![el(4, "img", &[("src", &format!("dcast://a/{img}"))], vec![])])]);
        let next = DcastEvent::new(9, EventPayload::Kf(domcast_format::KfEvent { epoch: 2, frame: mk_frame(tree, vec![], vec![]), extra: Default::default() }));
        hub.settled(c.id, 3, 0);
        hub.publish_read(1, &[next, mutation(10, 30, "after")]);
        // The viewer asks for the image before the font: the font still goes first.
        let hub = Mutex::new(hub);
        c.want(&hub, &[img.into(), font.into()], None);
        let hub = hub.into_inner().unwrap();
        let got = drain(&c);
        let t = types(&got);
        let states: Vec<u8> = t.iter().copied().filter(|&x| x != frame::ASSET).collect();
        assert_eq!(states, vec![frame::ACK, frame::KF, frame::EVENTS], "{t:?}");
        let ack: serde_json::Value = decode_json(&got[0].2).unwrap();
        assert_eq!(ack["seq"], json!(hub.seq()), "the ack names the read's last frame");
        let first_asset = t.iter().position(|&x| x == frame::ASSET).unwrap();
        assert!(first_asset > t.iter().position(|&x| x == frame::KF).unwrap(), "the keyframe before any bulk: {t:?}");
        let css_hash = DcastArchive::asset_hash(css.as_bytes());
        assert_eq!(asset_order(&got), vec![css_hash, font.to_string(), img.to_string()], "stylesheet, its font, then the rest; the old image never");
    }

    /// Principle 3: no head-of-line blocking. A large asset part-sent when a new document's
    /// keyframe is queued (here one the new document uses too) waits: every piece of the
    /// keyframe goes before any more of it, each only as the pacer's cap allows.
    #[test]
    fn a_part_sent_asset_never_delays_a_new_documents_keyframe() {
        let (mut hub, c) = joined_hub();
        drain(&c);
        c.got(0);
        let video = "00000000000000c3";
        hub.add_asset(video.into(), "video/mp4".into(), vec![1u8; 2 << 20]);
        hub.publish(&[doc_kf(0, 1, video, 10)]);
        let mut seen = 0usize;
        let mut step = |c: &Client| {
            let got = drain(c);
            seen += got.iter().map(|f| f.2.len() + 5).sum::<usize>();
            c.got(seen);
            got
        };
        let mut before = Vec::new();
        for _ in 0..6 {
            before.extend(step(&c));
        }
        assert!(asset_order(&before).contains(&video.to_string()), "the video is part-sent");
        // A large keyframe (120 KB) of a new document that shows the same video.
        hub.publish_read(1, &[doc_kf(5, 2, video, 120 * 1024)]);
        let mut after = Vec::new();
        for _ in 0..400 {
            after.extend(step(&c));
            if after.iter().filter(|f| f.0 == frame::ASSET).count() > 4 {
                break;
            }
        }
        let t = types(&after);
        let last_part = t.iter().rposition(|&x| x == frame::FRAME_PART).expect("the keyframe goes in pieces");
        let first_asset = t.iter().position(|&x| x == frame::ASSET).expect("then the video resumes");
        assert!(last_part < first_asset, "every piece of the keyframe before any more of the video: {t:?}");
        let (h, _) = decode_asset(&after[first_asset].2).unwrap();
        assert!(h.off > 0, "the video resumes where it was, not from the start");
    }

    /// A viewer whose link carries less than a keyframe per `max_queue_age` still gets whole
    /// keyframes: the frames behind a part-sent one are not stale while it goes, and a reset
    /// finishes it (before, it was cut off and a fresh one of the same size queued, again and
    /// again, and the viewer saw nothing).
    #[test]
    fn a_reset_finishes_a_part_sent_keyframe() {
        let mut hub = Hub::new(HubConfig { max_queue_age: Duration::from_millis(1), ..HubConfig::default() });
        let c = hub.connect(false);
        hub.join(&c, Resume::default());
        let mut seen: usize = drain(&c).iter().map(|f| f.2.len() + 5).sum();
        c.got(seen);
        let mut parts: HashMap<u32, (usize, usize)> = HashMap::new();
        let mut whole: Vec<u32> = Vec::new();
        hub.publish_read(1, &[doc_kf(0, 1, "00000000000000d1", 120 * 1024)]);
        for i in 0..200u64 {
            // The page keeps changing while the keyframe crawls out: every frame finds the queue
            // older than the limit.
            std::thread::sleep(Duration::from_millis(2));
            hub.publish_read(2 + i, &[mutation(1 + i, 100 + 2 * i as u32, "z")]);
            for f in drain_with(&c, Some(&hub)) {
                seen += f.2.len() + 5;
                match f.0 {
                    frame::KF => whole.push(f.1),
                    frame::FRAME_PART => {
                        let total = u32::from_le_bytes(f.2[4..8].try_into().unwrap()) as usize;
                        let e = parts.entry(f.1).or_insert((0, total));
                        e.0 += f.2.len() - 8;
                        if e.0 >= e.1 {
                            whole.push(f.1);
                        }
                    }
                    _ => {}
                }
            }
            c.got(seen);
        }
        assert!(!whole.is_empty(), "the keyframe arrives whole: {whole:?}");
        let cut = parts.iter().filter(|(s, (got, total))| got < total && !whole.contains(s)).count();
        assert!(cut <= 1, "no keyframe is cut off (but the one still on its way): {parts:?}");
    }

    const FONTS: [&str; 3] = ["/System/Library/Fonts/Supplemental/Arial.ttf", "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf"];

    /// What a viewer gets, in order: `kf`, `ev`, `font#v` (the whole file: `font`), `lacks
    /// ..` (a notice), `img`; pieces of one asset once.
    fn order(c: &Client, font: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (ty, _, p) in drain(c) {
            let name = match ty {
                frame::KF => "kf".to_string(),
                frame::EVENTS => "ev".to_string(),
                frame::FONT => format!("lacks {}", decode_json::<serde_json::Value>(&p).unwrap()["lacks"].as_str().unwrap()),
                frame::ASSET => {
                    let h = decode_asset(&p).unwrap().0;
                    let n = if h.hash != font { "img" } else { "font" };
                    h.sub.map_or(n.to_string(), |v| format!("{n}#{v}"))
                }
                _ => continue,
            };
            if out.last() != Some(&name) {
                out.push(name);
            }
        }
        out
    }

    fn font_page(epoch: u32, font: &str, img: &str, text: &str) -> DcastEvent {
        let body = vec![el(3, "img", &[("src", &format!("dcast://a/{img}"))], vec![]), el(4, "p", &[], vec![DomNode::text(5, text)])];
        let mut f = mk_frame(el(1, "html", &[], vec![el(2, "body", &[], body)]), vec![], vec![]);
        f.fonts = Some(format!("@font-face{{font-family:\"X\";src:url(\"dcast://a/{font}\")}}"));
        DcastEvent::new(1, EventPayload::Kf(domcast_format::KfEvent { epoch, frame: f, extra: Default::default() }))
    }

    /// A font only a nested frame uses goes as a subset too, however its rules come: in the
    /// keyframe, with a frame that is added, or restated (`frameFonts`).
    #[test]
    fn a_nested_frames_platform_font_goes_as_its_subset_first() {
        let Some(bytes) = FONTS.iter().find_map(|p| std::fs::read(p).ok()) else {
            return; // a host without fonts
        };
        let font = DcastArchive::asset_hash(&bytes);
        let rules = format!("@font-face{{font-family:\"X\";src:url(\"dcast://a/{font}\")}}");
        let frame_node = |fonts: Option<String>| {
            let mut f = mk_frame(el(12, "html", &[], vec![DomNode::text(13, "Hello")]), vec![], vec![]);
            f.fonts = fonts;
            el(10, "iframe", &[], vec![DomNode::Frame { id: 11, frame: Box::new(f) }])
        };
        let kf = |body: Vec<DomNode>| DcastEvent::new(1, EventPayload::Kf(domcast_format::KfEvent { epoch: 1, frame: mk_frame(el(1, "html", &[], body), vec![], vec![]), extra: Default::default() }));
        let mutate = |m: domcast_format::MutEvent| DcastEvent::new(2, EventPayload::Mut(domcast_format::MutEvent { epoch: 1, ..m }));
        let ways = [
            vec![kf(vec![frame_node(Some(rules.clone()))])],
            vec![kf(vec![]), mutate(domcast_format::MutEvent { add: vec![domcast_format::MutAdd { p: 1, prev: None, n: frame_node(Some(rules.clone())), extra: Default::default() }], ..Default::default() })],
            vec![kf(vec![frame_node(None)]), mutate(domcast_format::MutEvent { frame_fonts: vec![(11, rules.clone())], ..Default::default() })],
        ];
        for (i, evs) in ways.into_iter().enumerate() {
            let (mut hub, c) = joined_hub();
            drain(&c);
            let mut prep = WirePrep::default();
            hub.insert(prep.asset(font.clone(), "font/ttf".into(), bytes.clone()));
            for ev in evs {
                let (wire, ready) = prep.events(&[ev]);
                hub.insert(ready);
                hub.publish(&wire);
            }
            let got = order(&c, &font);
            assert!(got.ends_with(&["font#1".to_string(), "font".to_string()]), "way {i}: {got:?}");
        }
    }

    /// A platform font goes as its subset, ahead of images, and whole when nothing else waits.
    /// A character the subset lacks is announced ahead of the frame that brings it, and the larger
    /// subset follows the frame at once, never ahead of it; a document that needs nothing more
    /// gets no font bytes before its images; a viewer that has the whole file gets no subset.
    #[test]
    fn a_platform_font_goes_as_its_subset_first_and_what_it_lacks_is_said_ahead_of_the_text() {
        let Some(bytes) = FONTS.iter().find_map(|p| std::fs::read(p).ok()) else {
            return; // a host without fonts
        };
        let (font, img) = (DcastArchive::asset_hash(&bytes), "00000000000000a0".to_string());
        let (mut hub, c) = joined_hub();
        drain(&c);
        let mut prep = WirePrep::default();
        let whole = bytes.len();
        hub.insert(prep.asset(font.clone(), "font/ttf".into(), bytes));
        hub.insert(prep.asset(img.clone(), "image/png".into(), vec![2; 100]));
        let send = |hub: &mut Hub, prep: &mut WirePrep, ev: DcastEvent| {
            let (wire, ready) = prep.events(&[ev]);
            hub.insert(ready);
            hub.publish(&wire);
        };
        send(&mut hub, &mut prep, font_page(1, &font, &img, "Hello"));
        assert!(hub.subsets[&font].bytes.len() * 3 < whole, "{} of {whole}", hub.subsets[&font].bytes.len());
        // Before the whole file went: text the subset covers, then text it does not.
        send(&mut hub, &mut prep, mutation(2, 10, "World \u{201c}caf\u{e9}\u{201d}"));
        assert_eq!(order(&c, &font), ["kf", "ev", "font#1", "img", "font"]);

        // The same, with the whole file not there yet.
        let slow = hub.connect(false);
        hub.join(&slow, Resume::default());
        let sent = |c: &Client, v: u32| c.lanes.lock().unwrap().subs.get(&font) == Some(&v);
        while slow.lanes.lock().unwrap().assets.iter().any(|a| a.sub.is_some()) || !sent(&slow, 1) {
            let Poll::Send(_) = slow.poll_next() else { panic!("the subset is not sent") };
        }
        send(&mut hub, &mut prep, mutation(3, 20, "\u{416}"));
        assert_eq!(order(&slow, &font), ["lacks \u{416}\u{436}", "ev", "font#2", "img", "font"]);
        assert_eq!(order(&c, &font), ["ev"], "a viewer with the whole file needs no subset");

        // A new document: its text needs nothing more.
        let next = hub.connect(false);
        hub.join(&next, Resume::default());
        while next.lanes.lock().unwrap().assets.iter().any(|a| a.sub.is_some()) || !sent(&next, 2) {
            let Poll::Send(_) = next.poll_next() else { panic!("the subset is not sent") };
        }
        send(&mut hub, &mut prep, font_page(2, &font, &img, "Next \u{416}"));
        assert_eq!(order(&next, &font), ["kf", "img", "font"]);
        // A viewer that announced it.
        let has = hub.connect(false);
        hub.join(&has, Resume { last_seq: None, have: vec![font.clone()] });
        assert_eq!(order(&has, &font), ["kf", "img"]);
    }
}
