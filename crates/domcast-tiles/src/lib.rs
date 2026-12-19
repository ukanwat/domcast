//! Pixel tiles: the one place a domcast recording uses pixels.
//!
//! Elements whose truth is pixels (canvas 2D/WebGL, `<video>` without a fetchable source) are
//! cut out of the engine's own compositor output (`Page.startScreencast`) at their content box,
//! in device pixels, and encoded as one video track per element. Everything else stays DOM.
//!
//! [`TileCapture`] is sans-IO like the recording engine: the engine hands it the opaque
//! elements of each state ([`TileCapture::set_targets`]), forwards `Page.screencastFrame`
//! events and the results of the commands it asks for, and drains finished frames
//! ([`TileCapture::take_frames`]) into `tile` events + assets. The encoder is injected
//! ([`EncoderFactory`]); natively that is [`vp9::Vp9`].
//!
//! Capture per screencast frame:
//! 1. ack the frame (so the compositor keeps sending), keep only the newest while busy;
//! 2. read each target's content quad (`DOM.getBoxModel`) and the current scroll
//!    (`Page.getLayoutMetrics`); a quad read after the frame is shifted by the scroll delta
//!    between the frame (its own metadata) and the read, so window scroll never smears tiles;
//!    an element the engine does not paint (hidden, transparent, skipped: `checkVisibility()`) has
//!    no pixels of its own there, only what lies at its place, so it gives none until it paints;
//! 3. crop the visible part into the element's persistent buffer (parts scrolled out of view
//!    keep their last pixels), skip unchanged buffers, encode the rest.
//!
//! The screencast is composited in DIPs: at a device pixel ratio above 1 its frames are
//! downscaled. There the screencast crop only detects change, and the pixels of changed
//! elements come from one full-viewport `Page.captureScreenshot` (device pixels; a copy of
//! the current surface). A `clip` is not used: Chrome implements it by transiently changing
//! the viewport, which other observers of the page (the user's screen) can see. At DPR 1 the
//! screencast frame is already exact and nothing more is read.

#[cfg(feature = "vp9")]
pub mod vp9;

use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

/// One encoded access unit.
pub struct Encoded {
    pub bytes: Vec<u8>,
    /// Independently decodable (IDR).
    pub key: bool,
}

/// A video encoder for one track of fixed size.
pub trait TileEncoder: MaybeSend {
    /// Encodes one RGB8 frame (`w * h * 3` bytes, both even). `None` = nothing to emit.
    fn encode(&mut self, rgb: &[u8], force_key: bool) -> Option<Encoded>;
    /// [`Self::encode`] of a live track's frame captured at `now_ms` (its rate control spends
    /// bits per unit of time).
    fn encode_at(&mut self, rgb: &[u8], force_key: bool, now_ms: u64) -> Option<Encoded> {
        let _ = now_ms;
        self.encode(rgb, force_key)
    }
    /// A live track's new target rate (bits/s).
    fn set_bitrate(&mut self, bps: u64) {
        let _ = bps;
    }
    /// WebCodecs codec string for the stream starting at key unit `key_unit`.
    fn codec(&self, key_unit: &[u8]) -> String;
}

/// Makes encoders; one per track and frame size.
pub trait EncoderFactory: MaybeSend {
    fn create(&self, w: u32, h: u32, fps: u32) -> Option<Box<dyn TileEncoder>>;
    /// An encoder for a live track at `bps` bits/s (constant rate, see [`TileOpts::budget`]).
    fn create_live(&self, w: u32, h: u32, fps: u32, bps: u64) -> Option<Box<dyn TileEncoder>> {
        let _ = bps;
        self.create(w, h, fps)
    }
}

/// Coded size steps of a live track, as a fraction of its device-pixel size.
const SCALES: [f64; 5] = [1.0, 0.75, 0.5, 0.375, 0.25];
/// Bits per pixel per frame at which VP9's realtime mode still keeps a picture's structure: a
/// track whose rate gives less is coded smaller (fewer pixels, each with enough bits) and
/// shown stretched to its box.
const LIVE_BITS_PER_PIXEL: f64 = 0.1;
/// The budget swings by this factor while it probes the link (see the stream's media budget):
/// a track codes larger again only when the budget exceeds that swing, so a probe never
/// flips its size.
const SCALE_UP_MARGIN: f64 = 1.25;
/// A track's rate ceiling allows for at least this frame rate (its first frames, a still).
const LIVE_MIN_FPS: f64 = 15.0;

#[derive(Debug, Clone)]
pub struct TileOpts {
    /// Upper bound on encoded frames per second per tile.
    pub fps: u32,
    /// A key frame at least this often (bounds seek cost); also forced at every engine keyframe.
    pub key_interval_ms: u64,
    /// Screencast image format: `"png"` (lossless, ~2-3x the CPU) or `"jpeg"`.
    pub format: &'static str,
    /// JPEG quality when `format == "jpeg"`.
    pub quality: u8,
    /// Live: the bits/s all tracks together may produce, kept current by the stream from its
    /// viewers' links. Tracks are then constant-rate (their share of it), and a track whose
    /// share is too small for its size is coded smaller ([`SCALES`]). 0: no frame is taken until
    /// it is more (the newest one waits, so the last picture always arrives). `None`: constant quality
    /// at device pixels (files).
    pub budget: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
}

impl Default for TileOpts {
    fn default() -> Self {
        Self { fps: 30, key_interval_ms: 2000, format: "jpeg", quality: 92, budget: None }
    }
}

impl TileOpts {
    /// Live tracks: every frame the compositor makes (up to 60/s; a playing video's own rate),
    /// at the rate `budget` allows.
    pub fn live(budget: std::sync::Arc<std::sync::atomic::AtomicU64>) -> Self {
        Self { fps: 60, budget: Some(budget), ..Default::default() }
    }
}

/// A command the capture wants sent to the recorded page.
#[derive(Debug, Clone, PartialEq)]
pub struct TileCmd {
    pub method: &'static str,
    pub params: Value,
    pub followup: TileFollowup,
}

/// What to do with a [`TileCmd`]'s result.
#[derive(Debug, Clone, PartialEq)]
pub enum TileFollowup {
    Ignore,
    /// Content quad of a target for frame `seq`.
    Box { seq: u64, id: u32 },
    /// Scroll position after the quads of frame `seq`; the frame is processed now.
    Metrics { seq: u64 },
    /// Isolated-world handle of a target, for what only its own API tells (painted, protected).
    Node { id: u32 },
    /// Whether the engine paints the target at frame `seq`.
    Painted { seq: u64, id: u32 },
    DrmCheck { id: u32 },
    /// Device-pixel screenshot of the viewport (`vw` CSS px wide) for changed targets (id,
    /// content quad in viewport CSS px). Always used, even if newer frames were read since: a
    /// screenshot shows the current pixels.
    /// `at`: when the change was seen (the frame's time), the time of the pixels it reads.
    Shot { targets: ShotTargets, vw: f64, at: u64 },
}

/// A finished tile frame for the engine to emit (`asset` key + bytes, then a `tile` event).
#[derive(Debug, Clone, PartialEq)]
pub struct TileFrame {
    /// Host time (ms) the pixels were composited.
    pub now_ms: u64,
    pub id: u32,
    pub w: u32,
    pub h: u32,
    /// Content box size in CSS px.
    pub css: (f64, f64),
    pub key: bool,
    pub codec: Option<String>,
    /// Encoded access unit; empty for `drm`.
    pub bytes: Vec<u8>,
    pub drm: bool,
}

/// A target of the current state: its `.dcast` node id, its `backendNodeId` in the page (how
/// CDP addresses it) and whether it is a `<video>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub id: u32,
    pub backend: u64,
    pub video: bool,
}

/// A target's isolated-world object.
#[derive(Debug, Clone, PartialEq)]
enum Handle {
    None,
    Asked,
    Ready(String),
    /// It has none (gone, or no isolated world answered).
    Failed,
}

struct Track {
    backend: u64,
    video: bool,
    /// Coded size (even), RGB8 content-box pixels; `None` until first seen.
    w: u32,
    h: u32,
    css: (f64, f64),
    buf: Vec<u8>,
    /// Screencast-resolution copy of the box, for change detection when `buf` is device px.
    probe: Vec<u8>,
    enc: Option<Box<dyn TileEncoder>>,
    last_hash: Option<u64>,
    last_key_ms: u64,
    last_frame_ms: u64,
    force_key: bool,
    drm: bool,
    drm_checked_ms: Option<u64>,
    drm_inflight: bool,
    handle: Handle,
    /// The engine paints it (as of the last frame read).
    painted: bool,
    /// Live: coded size as a fraction of `w`x`h` (one of [`SCALES`]), and its pixels.
    scale: f64,
    scaled: Vec<u8>,
    /// Live: frames are timed by capture time; the frame rate it produces.
    live: bool,
    /// Live: its last rate (bits/s).
    bps: u64,
    fps_est: f64,
}

impl Track {
    fn new(backend: u64, video: bool) -> Self {
        Self {
            backend,
            video,
            w: 0,
            h: 0,
            css: (0.0, 0.0),
            buf: Vec::new(),
            probe: Vec::new(),
            enc: None,
            last_hash: None,
            last_key_ms: 0,
            last_frame_ms: 0,
            force_key: true,
            drm: false,
            drm_checked_ms: None,
            drm_inflight: false,
            handle: Handle::None,
            painted: true,
            scale: 1.0,
            scaled: Vec::new(),
            live: false,
            bps: 0,
            fps_est: 0.0,
        }
    }

    /// Coded size at `self.scale` (even).
    fn coded(&self) -> (u32, u32) {
        if self.scale >= 1.0 {
            return (self.w, self.h);
        }
        let even = |v: f64| ((v.round() as u32).max(2) + 1) & !1;
        (even(f64::from(self.w) * self.scale), even(f64::from(self.h) * self.scale))
    }
}

/// Targets of one screenshot: element id and content quad (CSS px).
type ShotTargets = Vec<(u32, [f64; 4])>;

struct Pending {
    now_ms: u64,
    data: String,
    scroll: (f64, f64),
    offset_top: f64,
    device_w: f64,
}

struct InFlight {
    frame: Pending,
    quads: BTreeMap<u32, [f64; 4]>,
    /// Targets the engine does not paint.
    hidden: Vec<u32>,
}

/// How often a `<video>` target is re-checked for protection (EME keys are set after load).
const DRM_RECHECK_MS: u64 = 2000;
const DRM_FN: &str = "function(){return !!this.mediaKeys}";
/// The engine's own answer to whether an element paints: `display`, `visibility`, `opacity` (its
/// own and its ancestors', across shadow trees) and `content-visibility`.
const PAINTED_FN: &str = "function(){return this.checkVisibility({visibilityProperty:true,opacityProperty:true,contentVisibilityAuto:true})}";

/// Sans-IO tile capture (see the crate docs).
pub struct TileCapture {
    opts: TileOpts,
    factory: Box<dyn EncoderFactory>,
    tracks: BTreeMap<u32, Track>,
    casting: bool,
    iso_ctx: Option<i64>,
    dpr: f64,
    /// The window's width in CSS px (`innerWidth`: the layout viewport with its scrollbar).
    view_w: f64,
    seq: u64,
    inflight: Option<InFlight>,
    queued: Option<Pending>,
    last_processed_ms: Option<u64>,
    /// Changed targets whose device-pixel screenshot was not usable: shot again at the next
    /// frame slot (a change is never lost, even if no later frame shows it).
    reshoot: Option<(ShotTargets, f64)>,
    shot_inflight: bool,
    /// Screenshots that came back at another scale (another client's capture), for diagnostics.
    pub shots_rejected: u64,
    out: Vec<TileFrame>,
    /// Encode/crop/decode time spent, in microseconds (host-measured CPU cost).
    pub cpu_us: u64,
}

impl TileCapture {
    pub fn new(opts: TileOpts, factory: Box<dyn EncoderFactory>) -> Self {
        Self {
            opts,
            factory,
            tracks: BTreeMap::new(),
            casting: false,
            iso_ctx: None,
            dpr: 1.0,
            view_w: 0.0,
            seq: 0,
            inflight: None,
            queued: None,
            last_processed_ms: None,
            reshoot: None,
            shot_inflight: false,
            shots_rejected: 0,
            out: Vec::new(),
            cpu_us: 0,
        }
    }

    /// The opaque elements of the newest engine state (top document). Starts the screencast
    /// when the first appears and stops it when none are left, so pages without pixel
    /// elements cost nothing.
    /// `dpr` is the page's device pixel ratio, `view_w` the window's width in CSS px (0 if
    /// unknown: the document's `clientWidth` stands in).
    pub fn set_targets(&mut self, targets: &[Target], iso_ctx: Option<i64>, dpr: f64, view_w: f64, now_ms: u64) -> Vec<TileCmd> {
        if self.iso_ctx != iso_ctx {
            // Handles live in the isolated world that made them.
            self.iso_ctx = iso_ctx;
            for tr in self.tracks.values_mut() {
                tr.handle = Handle::None;
            }
        }
        self.dpr = if dpr > 0.0 { dpr } else { 1.0 };
        self.view_w = view_w.max(0.0);
        self.tracks.retain(|id, _| targets.iter().any(|t| t.id == *id));
        for t in targets {
            self.tracks.entry(t.id).or_insert_with(|| Track::new(t.backend, t.video));
        }
        let mut cmds = self.element_reads(now_ms);
        if !self.tracks.is_empty() && !self.casting {
            self.casting = true;
            let mut p = json!({ "format": self.opts.format, "everyNthFrame": 1 });
            if self.opts.format == "jpeg" {
                p["quality"] = json!(self.opts.quality);
            }
            cmds.push(TileCmd { method: "Page.startScreencast", params: p, followup: TileFollowup::Ignore });
        } else if self.tracks.is_empty() && self.casting {
            self.casting = false;
            self.inflight = None;
            self.queued = None;
            cmds.push(TileCmd { method: "Page.stopScreencast", params: json!({}), followup: TileFollowup::Ignore });
        }
        cmds
    }

    /// The host abandoned the commands in flight (they read a document that is gone): nothing
    /// waits on their answers any more.
    pub fn abandon(&mut self) {
        self.inflight = None;
        self.shot_inflight = false;
        for tr in self.tracks.values_mut() {
            tr.drm_inflight = false;
            if tr.handle == Handle::Asked {
                tr.handle = Handle::None;
            }
        }
    }

    pub fn is_casting(&self) -> bool {
        self.casting
    }

    /// The engine emitted a keyframe: every track restarts with a key frame of its current
    /// pixels at that instant, so a late joiner (or a seek) never needs older tile data.
    pub fn on_keyframe(&mut self, now_ms: u64) {
        let start = Clock::start();
        for (&id, tr) in self.tracks.iter_mut() {
            if tr.drm {
                if tr.w > 0 && tr.painted {
                    self.out.push(drm_frame(id, tr, now_ms));
                }
                continue;
            }
            tr.force_key = true;
            // (Not painted now: its key frame is the first one it paints.)
            if tr.buf.is_empty() || !tr.painted {
                continue;
            }
            if let Some(f) = encode(id, tr, now_ms) {
                self.out.push(f);
            }
        }
        self.cpu_us += start.elapsed_us();
    }

    /// `Page.screencastFrame`.
    pub fn on_frame(&mut self, p: &Value, now_ms: u64) -> Vec<TileCmd> {
        let mut cmds = Vec::new();
        if let Some(sid) = p.get("sessionId") {
            cmds.push(TileCmd {
                method: "Page.screencastFrameAck",
                params: json!({ "sessionId": sid }),
                followup: TileFollowup::Ignore,
            });
        }
        let (Some(data), Some(md)) = (p.get("data").and_then(Value::as_str), p.get("metadata")) else {
            return cmds;
        };
        if !self.casting {
            return cmds;
        }
        let num = |k: &str| md.get(k).and_then(Value::as_f64).unwrap_or(0.0);
        self.queued = Some(Pending {
            now_ms,
            data: data.to_string(),
            scroll: (num("scrollOffsetX"), num("scrollOffsetY")),
            offset_top: num("offsetTop"),
            device_w: num("deviceWidth"),
        });
        cmds.extend(self.tick(now_ms));
        cmds
    }

    /// Starts reading the queued frame when idle and the frame budget allows; re-checks
    /// videos for protection. Call from the engine's tick too.
    pub fn tick(&mut self, now_ms: u64) -> Vec<TileCmd> {
        let mut cmds = self.element_reads(now_ms);
        let gap = 1000 / u64::from(self.opts.fps.max(1));
        if !self.shot_inflight
            && self.inflight.is_none()
            && self.last_processed_ms.is_none_or(|l| now_ms >= l + gap)
            && let Some((targets, vw)) = self.reshoot.take()
        {
            self.last_processed_ms = Some(now_ms);
            cmds.push(self.shot_cmd(targets, vw, now_ms));
            return cmds;
        }
        if self.inflight.is_some() || self.queued.is_none() {
            return cmds;
        }
        if self.last_processed_ms.is_some_and(|l| now_ms < l + gap) {
            return cmds;
        }
        // A frame waits until each target can be asked whether it paints.
        if self.tracks.values().any(|tr| tr.handle == Handle::Asked) {
            return cmds;
        }
        // The link takes no more for now: the newest frame waits here, uncoded.
        if self.opts.budget.as_ref().is_some_and(|b| b.load(std::sync::atomic::Ordering::Relaxed) == 0) {
            return cmds;
        }
        let frame = self.queued.take().expect("checked");
        self.seq += 1;
        let seq = self.seq;
        for (&id, tr) in &self.tracks {
            cmds.push(TileCmd {
                method: "DOM.getBoxModel",
                params: json!({ "backendNodeId": tr.backend }),
                followup: TileFollowup::Box { seq, id },
            });
            if let Handle::Ready(oid) = &tr.handle {
                cmds.push(call_on(oid, PAINTED_FN, TileFollowup::Painted { seq, id }));
            }
        }
        cmds.push(TileCmd { method: "Page.getLayoutMetrics", params: json!({}), followup: TileFollowup::Metrics { seq } });
        self.inflight = Some(InFlight { frame, quads: BTreeMap::new(), hidden: Vec::new() });
        cmds
    }

    /// Feeds back a command result (`None` = the command failed).
    pub fn on_response(&mut self, f: TileFollowup, result: Option<&Value>, now_ms: u64) -> Vec<TileCmd> {
        match f {
            TileFollowup::Ignore => Vec::new(),
            TileFollowup::Box { seq, id } => {
                if let (Some(inf), Some(q)) = (self.inflight.as_mut().filter(|_| seq == self.seq), result.and_then(content_rect)) {
                    inf.quads.insert(id, q);
                }
                Vec::new()
            }
            TileFollowup::Metrics { seq } => {
                if seq != self.seq {
                    return Vec::new();
                }
                let Some(inf) = self.inflight.take() else {
                    return Vec::new();
                };
                let vv = result.and_then(|r| r.get("cssVisualViewport"));
                let num = |k: &str| vv.and_then(|v| v.get(k)).and_then(Value::as_f64);
                let scroll_now = vv.map(|_| (num("pageX").unwrap_or(0.0), num("pageY").unwrap_or(0.0)));
                // The window's width in CSS px (the space of the quads): frames and screenshots
                // cover it, so their scale is image width / this. It is the viewport the engine
                // knows, not the document's `clientWidth` plus a scrollbar width: a page that
                // hides its scrollbar (a modal sets `overflow: hidden`) or reserves a gutter
                // changes those, not the window (Commons' video dialog read 1295 for a 1280 px
                // window, which sent every frame through a 2 s screenshot). (Screencast
                // metadata's `deviceWidth` is not reliable under emulation.)
                let css_w = if self.view_w > 0.0 { self.view_w } else { num("clientWidth").unwrap_or(inf.frame.device_w) };
                self.last_processed_ms = Some(now_ms);
                let mut cmds = self.process(inf, scroll_now, css_w);
                cmds.extend(self.tick(now_ms));
                cmds
            }
            TileFollowup::Shot { targets, vw, at } => {
                self.shot_inflight = false;
                let start = Clock::start();
                let img = result
                    .and_then(|r| r.get("data")?.as_str())
                    .and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok())
                    .and_then(|b| image::load_from_memory(&b).ok());
                // Another client's capture can momentarily change the output scale: only a
                // device-pixel image is used. Otherwise the same targets are shot again at the
                // next frame slot (`tick`), unless a newer frame's shot covers them first.
                let img = img.filter(|i| (i.width() as f64 - vw * self.dpr).abs() <= 2.0);
                if img.is_none() {
                    self.cpu_us += start.elapsed_us();
                    self.shots_rejected += 1;
                    let (mut all, _) = self.reshoot.take().unwrap_or_default();
                    all.retain(|(id, _)| !targets.iter().any(|(t, _)| t == id));
                    all.extend(targets);
                    self.reshoot = Some((all, vw));
                    return Vec::new();
                }
                if let Some(img) = img {
                    let img = img.into_rgb8();
                    let (iw, ih) = (img.width() as i64, img.height() as i64);
                    for (id, q) in targets {
                        let Some(tr) = self.tracks.get_mut(&id) else { continue };
                        let (ox, oy) = ((q[0] * self.dpr).round() as i64, (q[1] * self.dpr).round() as i64);
                        paste(&mut tr.buf, tr.w as i64, tr.h as i64, img.as_raw(), iw, ih, -ox, -oy);
                        if let Some(f) = encode(id, tr, at) {
                            self.out.push(f);
                        }
                    }
                }
                self.cpu_us += start.elapsed_us();
                Vec::new()
            }
            TileFollowup::Node { id } => {
                let oid = result.and_then(|r| r.pointer("/object/objectId")).and_then(Value::as_str);
                if let Some(tr) = self.tracks.get_mut(&id) {
                    tr.handle = oid.map_or(Handle::Failed, |o| Handle::Ready(o.to_string()));
                }
                self.tick(now_ms)
            }
            TileFollowup::Painted { seq, id } => {
                let painted = result.and_then(|r| r.pointer("/result/value")).and_then(Value::as_bool);
                if let (Some(inf), Some(false)) = (self.inflight.as_mut().filter(|_| seq == self.seq), painted) {
                    inf.hidden.push(id);
                }
                Vec::new()
            }
            TileFollowup::DrmCheck { id } => {
                let drm = result.and_then(|r| r.pointer("/result/value")).and_then(Value::as_bool) == Some(true);
                if let Some(tr) = self.tracks.get_mut(&id) {
                    tr.drm_inflight = false;
                    // Announced with its box at the next frame (see `process`).
                    tr.drm |= drm;
                }
                Vec::new()
            }
        }
    }

    /// Finished frames, in capture order.
    pub fn take_frames(&mut self) -> Vec<TileFrame> {
        std::mem::take(&mut self.out)
    }

    /// What only the elements themselves tell: their handles, then whether a video is protected.
    fn element_reads(&mut self, now_ms: u64) -> Vec<TileCmd> {
        let Some(ctx) = self.iso_ctx else {
            return Vec::new();
        };
        let mut cmds = Vec::new();
        for (&id, tr) in self.tracks.iter_mut() {
            if tr.handle == Handle::None {
                tr.handle = Handle::Asked;
                cmds.push(TileCmd {
                    method: "DOM.resolveNode",
                    params: json!({ "backendNodeId": tr.backend, "executionContextId": ctx, "objectGroup": "domcast-tiles" }),
                    followup: TileFollowup::Node { id },
                });
            }
            let Handle::Ready(oid) = &tr.handle else { continue };
            if !tr.video || tr.drm || tr.drm_inflight || tr.drm_checked_ms.is_some_and(|t| now_ms < t + DRM_RECHECK_MS) {
                continue;
            }
            tr.drm_inflight = true;
            tr.drm_checked_ms = Some(now_ms);
            cmds.push(call_on(oid, DRM_FN, TileFollowup::DrmCheck { id }));
        }
        cmds
    }

    fn process(&mut self, inf: InFlight, scroll_now: Option<(f64, f64)>, css_w: f64) -> Vec<TileCmd> {
        let start = Clock::start();
        let mut cmds = Vec::new();
        let InFlight { frame, mut quads, hidden } = inf;
        for (id, tr) in self.tracks.iter_mut() {
            // (No box: not rendered.)
            tr.painted = quads.contains_key(id) && !hidden.contains(id);
        }
        quads.retain(|id, _| !hidden.contains(id));
        let decoded = (!quads.is_empty())
            .then(|| base64::engine::general_purpose::STANDARD.decode(frame.data.as_bytes()).ok())
            .flatten()
            .and_then(|b| image::load_from_memory(&b).ok());
        let Some(img) = decoded else {
            return cmds;
        };
        let img = img.into_rgb8();
        let (iw, ih) = (img.width() as i64, img.height() as i64);
        let scale = if css_w > 0.0 { iw as f64 / css_w } else { 1.0 };
        // Device pixels need a screenshot when the screencast is downscaled.
        let hidpi = self.dpr > scale + 0.01;
        let out_scale = if hidpi { self.dpr } else { scale };
        let scroll = scroll_now.unwrap_or(frame.scroll);
        // Quads are viewport coordinates at read time; the frame was composited at its own
        // scroll offset.
        let (dx, dy) = (scroll.0 - frame.scroll.0, scroll.1 - frame.scroll.1);
        let px = img.as_raw();
        let mut shot = Vec::new();
        // Live: the budget is shared by the tracks that changed in the last second.
        let active = self.tracks.values().filter(|t| t.last_frame_ms + 1000 >= frame.now_ms).count().max(1) as u64;
        for (id, q) in quads {
            let Some(tr) = self.tracks.get_mut(&id) else { continue };
            if q[2] * out_scale < 2.0 || q[3] * out_scale < 2.0 {
                continue;
            }
            let even = |v: f64| (v.round() as u32 + 1) & !1;
            let (w, h) = (even(q[2] * out_scale), even(q[3] * out_scale));
            if (w, h) != (tr.w, tr.h) || (q[2], q[3]) != tr.css {
                tr.w = w;
                tr.h = h;
                tr.css = (q[2], q[3]);
                tr.buf = vec![0; (w * h * 3) as usize];
                tr.probe.clear();
                tr.enc = None;
                tr.last_hash = None;
                tr.force_key = true;
            }
            if tr.drm {
                // Protected pixels are black to the compositor: a placeholder of this box.
                if tr.force_key {
                    tr.force_key = false;
                    self.out.push(drm_frame(id, tr, frame.now_ms));
                }
                continue;
            }
            // The box in the frame, at frame scale.
            let ox = ((q[0] + dx) * scale).round() as i64;
            let oy = ((q[1] + dy - frame.offset_top) * scale).round() as i64;
            let (pw, ph) = if hidpi { (even(q[2] * scale) as i64, even(q[3] * scale) as i64) } else { (w as i64, h as i64) };
            if ox + pw <= 0 || oy + ph <= 0 || ox >= iw || oy >= ih {
                continue; // entirely out of view: nothing new to see
            }
            let target = if hidpi {
                if tr.probe.len() != (pw * ph * 3) as usize {
                    tr.probe = vec![0; (pw * ph * 3) as usize];
                }
                &mut tr.probe
            } else {
                &mut tr.buf
            };
            paste(target, pw, ph, px, iw, ih, -ox, -oy);
            let mut hs = std::collections::hash_map::DefaultHasher::new();
            target.hash(&mut hs);
            let hash = hs.finish();
            if Some(hash) == tr.last_hash && !tr.force_key {
                continue;
            }
            if frame.now_ms >= tr.last_key_ms + self.opts.key_interval_ms {
                tr.force_key = true;
            }
            tr.last_hash = Some(hash);
            if let Some(budget) = &self.opts.budget {
                // (0 while a frame taken before the hold is being coded: the track keeps its rate.)
                let bps = match budget.load(std::sync::atomic::Ordering::Relaxed) {
                    0 => tr.bps,
                    b => b / active,
                };
                tr.bps = bps;
                tr.live = true;
                live_rate(tr, bps, frame.now_ms);
                if tr.enc.is_none() {
                    let (cw, ch) = tr.coded();
                    tr.enc = self.factory.create_live(cw, ch, self.opts.fps, bps);
                }
            } else if tr.enc.is_none() {
                tr.enc = self.factory.create(w, h, self.opts.fps);
            }
            if !hidpi {
                if let Some(f) = encode(id, tr, frame.now_ms) {
                    self.out.push(f);
                }
                continue;
            }
            shot.push((id, q));
        }
        if !shot.is_empty() {
            // This shot also covers targets still waiting for one.
            if let Some((mut waiting, _)) = self.reshoot.take() {
                waiting.retain(|(id, _)| !shot.iter().any(|(s, _)| s == id));
                shot.extend(waiting);
            }
            cmds.push(self.shot_cmd(shot, css_w, frame.now_ms));
        }
        self.cpu_us += start.elapsed_us();
        cmds
    }

    fn shot_cmd(&mut self, targets: ShotTargets, vw: f64, at: u64) -> TileCmd {
        self.shot_inflight = true;
        let mut p = json!({ "format": self.opts.format, "optimizeForSpeed": true });
        if self.opts.format == "jpeg" {
            p["quality"] = json!(self.opts.quality);
        }
        TileCmd { method: "Page.captureScreenshot", params: p, followup: TileFollowup::Shot { targets, vw, at } }
    }
}

fn call_on(object: &str, function: &str, followup: TileFollowup) -> TileCmd {
    TileCmd {
        method: "Runtime.callFunctionOn",
        params: json!({ "objectId": object, "functionDeclaration": function, "returnByValue": true }),
        followup,
    }
}

/// Copies `src` (`sw`x`sh` RGB8) into `dst` (`dw`x`dh`) with `src`'s origin at `(x, y)` of
/// `dst`, clipped to both.
#[allow(clippy::too_many_arguments)]
fn paste(dst: &mut [u8], dw: i64, dh: i64, src: &[u8], sw: i64, sh: i64, x: i64, y: i64) {
    let (x0, y0) = (x.max(0), y.max(0));
    let (x1, y1) = ((x + sw).min(dw), (y + sh).min(dh));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let row = ((x1 - x0) * 3) as usize;
    for dy in y0..y1 {
        let s = (((dy - y) * sw + (x0 - x)) * 3) as usize;
        let d = ((dy * dw + x0) * 3) as usize;
        dst[d..d + row].copy_from_slice(&src[s..s + row]);
    }
}

fn drm_frame(id: u32, tr: &Track, now_ms: u64) -> TileFrame {
    TileFrame { now_ms, id, w: tr.w, h: tr.h, css: tr.css, key: true, codec: None, bytes: Vec::new(), drm: true }
}

/// Live: sets a track's rate, and its coded size for it. A size change starts a new encoder
/// (and a key frame); a rate change within a size is the encoder's own.
fn live_rate(tr: &mut Track, bps: u64, now_ms: u64) {
    // Frames per second this track is producing (at least 1: a still canvas).
    let fps = tr.fps_est.max(1.0);
    let fit = ((bps as f64 / fps) / (LIVE_BITS_PER_PIXEL * f64::from(tr.w) * f64::from(tr.h))).sqrt();
    let down = SCALES.iter().copied().find(|s| *s <= fit).unwrap_or(SCALES[SCALES.len() - 1]);
    let up = SCALES.iter().copied().find(|s| *s * SCALE_UP_MARGIN <= fit).unwrap_or(SCALES[SCALES.len() - 1]);
    // Past what a full-size picture needs (with the swing above), more bits show nothing: they
    // only fill the link, until it drops some (a 0.5 Mpx video at 60/s was given 3 Mbit/s and
    // growing: 250 KB in flight and a 2 s stall on a quiet link).
    let bps = bps.min((LIVE_BITS_PER_PIXEL * SCALE_UP_MARGIN * SCALE_UP_MARGIN * f64::from(tr.w) * f64::from(tr.h) * fps.max(LIVE_MIN_FPS)) as u64);
    let next = if down < tr.scale { down } else if up > tr.scale { up } else { tr.scale };
    if next != tr.scale {
        tr.scale = next;
        tr.enc = None;
        tr.force_key = true;
    } else if let Some(enc) = tr.enc.as_mut() {
        enc.set_bitrate(bps);
    }
    // Frame rate: an exponential average of the frame intervals (one second's weight).
    if tr.last_frame_ms > 0 && now_ms > tr.last_frame_ms {
        let inst = 1000.0 / (now_ms - tr.last_frame_ms) as f64;
        let k = ((now_ms - tr.last_frame_ms) as f64 / 1000.0).min(1.0);
        tr.fps_est += (inst - tr.fps_est) * k;
    }
}

fn encode(id: u32, tr: &mut Track, now_ms: u64) -> Option<TileFrame> {
    let (cw, ch) = tr.coded();
    if (cw, ch) != (tr.w, tr.h) {
        let full = image::RgbImage::from_raw(tr.w, tr.h, std::mem::take(&mut tr.buf))?;
        tr.scaled = image::imageops::thumbnail(&full, cw, ch).into_raw();
        tr.buf = full.into_raw();
    }
    let live = tr.live;
    let enc = tr.enc.as_mut()?;
    let px = if (cw, ch) != (tr.w, tr.h) { &tr.scaled } else { &tr.buf };
    let e = if live { enc.encode_at(px, tr.force_key, now_ms)? } else { enc.encode(px, tr.force_key)? };
    if e.bytes.is_empty() {
        return None;
    }
    // A track starts with a key frame: drop deltas until one exists.
    if !e.key && tr.last_frame_ms == 0 && tr.force_key {
        return None;
    }
    tr.last_frame_ms = now_ms.max(1);
    if e.key {
        tr.force_key = false;
        tr.last_key_ms = now_ms;
    }
    let codec = e.key.then(|| enc.codec(&e.bytes));
    Some(TileFrame { now_ms, id, w: cw, h: ch, css: tr.css, key: e.key, codec, bytes: e.bytes, drm: false })
}

/// RGB8 (`w`x`h`, both even) to planar I420 (`w*h*3/2` bytes: Y, U, V), BT.601 limited range
/// with 2x2 chroma averaging, rounded.
pub fn rgb_to_i420(rgb: &[u8], w: usize, h: usize, out: &mut [u8]) {
    let (y_plane, uv) = out.split_at_mut(w * h);
    let (u_plane, v_plane) = uv.split_at_mut(w * h / 4);
    for (px, y) in rgb.as_chunks::<3>().0.iter().zip(y_plane.iter_mut()) {
        let (r, g, b) = (i32::from(px[0]), i32::from(px[1]), i32::from(px[2]));
        *y = ((66 * r + 129 * g + 25 * b + 128) >> 8).wrapping_add(16) as u8;
    }
    let cw = w / 2;
    for cy in 0..h / 2 {
        for cx in 0..cw {
            let (mut r, mut g, mut b) = (0, 0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = ((2 * cy + dy) * w + 2 * cx + dx) * 3;
                r += i32::from(rgb[p]);
                g += i32::from(rgb[p + 1]);
                b += i32::from(rgb[p + 2]);
            }
            u_plane[cy * cw + cx] = (((-38 * r - 74 * g + 112 * b + 512) >> 10) + 128) as u8;
            v_plane[cy * cw + cx] = (((112 * r - 94 * g - 18 * b + 512) >> 10) + 128) as u8;
        }
    }
}

/// How a replayed region compares with the recorded pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionMatch {
    /// Mean SSIM over 8x8 luma windows (1 = identical).
    pub ssim: f64,
    /// Mean absolute luma difference (0..255).
    pub mad: f64,
}

impl RegionMatch {
    /// The replay shows the recorded pixels: structure kept (SSIM) and no large shift in
    /// brightness or colour (an all-black or missing region fails even where the recording is
    /// mostly dark).
    pub fn ok(&self) -> bool {
        self.ssim >= 0.90 && self.mad <= 6.0
    }
}

/// Compares `actual` (RGB8 `aw`x`ah`, e.g. a crop of a replay screenshot) with `reference`
/// (RGB8 `rw`x`rh`, e.g. a decoded tile frame), resizing the reference to the actual size.
pub fn compare_region(reference: &[u8], rw: u32, rh: u32, actual: &[u8], aw: u32, ah: u32) -> Option<RegionMatch> {
    let r = image::RgbImage::from_raw(rw, rh, reference.to_vec())?;
    let a = image::RgbImage::from_raw(aw, ah, actual.to_vec())?;
    let r = image::imageops::resize(&r, aw, ah, image::imageops::FilterType::Triangle);
    let luma = |p: &image::Rgb<u8>| 0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]);
    let (la, lr): (Vec<f64>, Vec<f64>) = a.pixels().zip(r.pixels()).map(|(x, y)| (luma(x), luma(y))).unzip();
    let (w, h) = (aw as usize, ah as usize);
    let mad = la.iter().zip(&lr).map(|(x, y)| (x - y).abs()).sum::<f64>() / la.len().max(1) as f64;
    let (c1, c2) = ((0.01f64 * 255.0).powi(2), (0.03f64 * 255.0).powi(2));
    let (mut total, mut n) = (0.0, 0.0);
    for by in (0..h.saturating_sub(7)).step_by(8) {
        for bx in (0..w.saturating_sub(7)).step_by(8) {
            let (mut sa, mut sb, mut saa, mut sbb, mut sab) = (0.0, 0.0, 0.0, 0.0, 0.0);
            for y in by..by + 8 {
                for x in bx..bx + 8 {
                    let (pa, pb) = (la[y * w + x], lr[y * w + x]);
                    sa += pa;
                    sb += pb;
                    saa += pa * pa;
                    sbb += pb * pb;
                    sab += pa * pb;
                }
            }
            let (ma, mb) = (sa / 64.0, sb / 64.0);
            let (va, vb, cov) = (saa / 64.0 - ma * ma, sbb / 64.0 - mb * mb, sab / 64.0 - ma * mb);
            total += ((2.0 * ma * mb + c1) * (2.0 * cov + c2)) / ((ma * ma + mb * mb + c1) * (va + vb + c2));
            n += 1.0;
        }
    }
    Some(RegionMatch { ssim: if n == 0.0 { 1.0 } else { total / n }, mad })
}

/// `[x, y, w, h]` (CSS px, viewport) of the content box from a `DOM.getBoxModel` result. A
/// transformed element uses its quad's bounding box.
fn content_rect(r: &Value) -> Option<[f64; 4]> {
    let q: Vec<f64> = r.pointer("/model/content")?.as_array()?.iter().filter_map(Value::as_f64).collect();
    if q.len() != 8 {
        return None;
    }
    let xs = [q[0], q[2], q[4], q[6]];
    let ys = [q[1], q[3], q[5], q[7]];
    let min = |v: [f64; 4]| v.iter().copied().fold(f64::INFINITY, f64::min);
    let max = |v: [f64; 4]| v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Some([min(xs), min(ys), max(xs) - min(xs), max(ys) - min(ys)])
}

/// CPU-time measurement where a clock exists (natively); zero on wasm32.
struct Clock(#[cfg(not(target_arch = "wasm32"))] std::time::Instant);

impl Clock {
    fn start() -> Self {
        Clock(
            #[cfg(not(target_arch = "wasm32"))]
            std::time::Instant::now(),
        )
    }

    fn elapsed_us(&self) -> u64 {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.0.elapsed().as_micros() as u64
        }
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Raw;
    impl TileEncoder for Raw {
        fn encode(&mut self, rgb: &[u8], force_key: bool) -> Option<Encoded> {
            Some(Encoded { bytes: rgb.to_vec(), key: force_key })
        }
        fn codec(&self, _: &[u8]) -> String {
            "raw".into()
        }
    }
    struct RawFactory;
    impl EncoderFactory for RawFactory {
        fn create(&self, _: u32, _: u32, _: u32) -> Option<Box<dyn TileEncoder>> {
            Some(Box::new(Raw))
        }
    }

    fn png_frame(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> String {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb(f(x, y)));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        base64::engine::general_purpose::STANDARD.encode(out.into_inner())
    }

    fn quad(x: f64, y: f64, w: f64, h: f64) -> Value {
        json!({ "model": { "content": [x, y, x + w, y, x + w, y + h, x, y + h] } })
    }

    /// Drives one frame through the capture, answering its commands like the page would.
    fn feed(tc: &mut TileCapture, data: String, frame_scroll: f64, now_scroll: f64, rect: (f64, f64, f64, f64), now: u64) {
        let p = json!({ "data": data, "sessionId": 1,
            "metadata": { "deviceWidth": 100.0, "deviceHeight": 100.0, "scrollOffsetX": 0.0, "scrollOffsetY": frame_scroll, "offsetTop": 0.0 } });
        let mut q: std::collections::VecDeque<TileCmd> = tc.on_frame(&p, now).into();
        while let Some(c) = q.pop_front() {
            let res = match c.method {
                "DOM.getBoxModel" => Some(quad(rect.0, rect.1, rect.2, rect.3)),
                "Page.getLayoutMetrics" => Some(json!({ "cssVisualViewport": { "pageX": 0.0, "pageY": now_scroll, "clientWidth": 100.0 } })),
                // A DPR-2 viewport of 100x100 CSS px; only the target box is red.
                "Page.captureScreenshot" => Some(json!({ "data": png_frame(200, 200, |x, y| {
                    if (20..80).contains(&x) && (40..60).contains(&y) { [200, 10, 10] } else { [0, 0, 0] }
                }) })),
                _ => None,
            };
            q.extend(tc.on_response(c.followup, res.as_ref(), now));
        }
    }

    /// The frame's scale is image width / the window's CSS width (the viewport), never the
    /// document's `clientWidth` plus a scrollbar: a page that reserves or drops a gutter (a modal
    /// sets `overflow: hidden`, `scrollbar-gutter: stable`) changes those, not the window. Read
    /// that way, a 1280 px window measured 1295 on Commons' video dialog and every frame went
    /// through a full-page screenshot (~0.3 frames/s: the video stayed black).
    #[test]
    fn a_page_gutter_never_sends_dpr1_frames_through_screenshots() {
        let mut tc = TileCapture::new(TileOpts { fps: 1000, ..Default::default() }, Box::new(RawFactory));
        tc.set_targets(&[Target { id: 7, backend: 7, video: true }], None, 1.0, 100.0, 0);
        let mut shots = 0;
        let mut frames = 0;
        for (i, client_w) in [100.0, 85.0, 115.0, 100.0].into_iter().enumerate() {
            let now = 10 + i as u64 * 40;
            let img = png_frame(100, 100, |x, y| if (20..60).contains(&x) && (40..60).contains(&y) { [i as u8 * 50, 0, 0] } else { [0, 0, 255] });
            let p = json!({ "data": img, "sessionId": 1,
                "metadata": { "deviceWidth": 100.0, "deviceHeight": 100.0, "scrollOffsetX": 0.0, "scrollOffsetY": 0.0, "offsetTop": 0.0 } });
            let mut q: std::collections::VecDeque<TileCmd> = tc.on_frame(&p, now).into();
            while let Some(c) = q.pop_front() {
                let res = match c.method {
                    "DOM.getBoxModel" => Some(quad(20.0, 40.0, 40.0, 20.0)),
                    "Page.getLayoutMetrics" => Some(json!({ "cssVisualViewport": { "pageX": 0.0, "pageY": 0.0, "clientWidth": client_w } })),
                    "Page.captureScreenshot" => {
                        shots += 1;
                        None
                    }
                    _ => None,
                };
                q.extend(tc.on_response(c.followup, res.as_ref(), now));
            }
            frames += tc.take_frames().len();
        }
        assert_eq!(shots, 0, "a DPR-1 frame is its own pixels");
        assert_eq!(frames, 4, "every changed frame is encoded");
    }

    #[test]
    fn crops_content_box_in_device_px_and_skips_unchanged() {
        let mut tc = TileCapture::new(TileOpts { fps: 1000, ..Default::default() }, Box::new(RawFactory));
        let cmds = tc.set_targets(&[Target { id: 7, backend: 7, video: false }], None, 1.0, 0.0, 0);
        assert_eq!(cmds[0].method, "Page.startScreencast");
        // 200x100 image for a 100-CSS-px-wide device: DPR 2. Element at CSS (10,20) 30x10.
        let img = png_frame(200, 100, |x, y| if (20..80).contains(&x) && (40..60).contains(&y) { [255, 0, 0] } else { [0, 0, 255] });
        feed(&mut tc, img.clone(), 0.0, 0.0, (10.0, 20.0, 30.0, 10.0), 10);
        let f = tc.take_frames();
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].w, f[0].h, f[0].key), (60, 20, true));
        assert!(f[0].bytes.chunks(3).all(|p| p == [255, 0, 0]), "exact crop");
        feed(&mut tc, img, 0.0, 0.0, (10.0, 20.0, 30.0, 10.0), 20);
        assert!(tc.take_frames().is_empty(), "unchanged pixels are not re-encoded");
    }

    #[test]
    fn scroll_between_frame_and_read_is_compensated() {
        let mut tc = TileCapture::new(TileOpts { fps: 1000, ..Default::default() }, Box::new(RawFactory));
        tc.set_targets(&[Target { id: 1, backend: 1, video: false }], None, 1.0, 0.0, 0);
        let img = png_frame(100, 100, |x, y| if (10..20).contains(&x) && (30..40).contains(&y) { [0, 255, 0] } else { [0, 0, 0] });
        // Frame composited at scrollY 0 with the element at y=30; read after scrolling 5px.
        feed(&mut tc, img, 0.0, 5.0, (10.0, 25.0, 10.0, 10.0), 10);
        let f = tc.take_frames();
        assert!(f[0].bytes.chunks(3).all(|p| p == [0, 255, 0]));
    }

    #[test]
    fn hidpi_pixels_come_from_a_device_pixel_screenshot() {
        let mut tc = TileCapture::new(TileOpts { fps: 1000, ..Default::default() }, Box::new(RawFactory));
        tc.set_targets(&[Target { id: 3, backend: 3, video: false }], None, 2.0, 0.0, 0);
        // DIP-sized screencast frame (100 px for 100 CSS px) of a DPR-2 page.
        let img = png_frame(100, 100, |_, _| [0, 0, 0]);
        feed(&mut tc, img, 0.0, 0.0, (10.0, 20.0, 30.0, 10.0), 10);
        let f = tc.take_frames();
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].w, f[0].h, f[0].css), (60, 20, (30.0, 10.0)));
        assert!(f[0].bytes.chunks(3).all(|p| p == [200, 10, 10]), "pixels from the screenshot");
    }

    /// Another client's capture can return the surface at another scale. The change is then
    /// shot again at the next frame slot, even if no later screencast frame shows it (e.g. the
    /// page stopped drawing right after): the last state is never lost.
    #[test]
    fn a_screenshot_at_another_scale_is_taken_again_without_a_new_frame() {
        let mut tc = TileCapture::new(TileOpts { fps: 1000, ..Default::default() }, Box::new(RawFactory));
        tc.set_targets(&[Target { id: 3, backend: 3, video: false }], None, 2.0, 0.0, 0);
        let p = json!({ "data": png_frame(100, 100, |_, _| [0, 0, 0]), "sessionId": 1,
            "metadata": { "deviceWidth": 100.0, "deviceHeight": 100.0, "scrollOffsetX": 0.0, "scrollOffsetY": 0.0, "offsetTop": 0.0 } });
        let answer = |tc: &mut TileCapture, cmds: Vec<TileCmd>, dpr_shot: u32, now: u64| {
            let mut q: std::collections::VecDeque<TileCmd> = cmds.into();
            let mut shots = 0;
            while let Some(c) = q.pop_front() {
                let res = match c.method {
                    "DOM.getBoxModel" => Some(quad(10.0, 20.0, 30.0, 10.0)),
                    "Page.getLayoutMetrics" => Some(json!({ "cssVisualViewport": { "pageX": 0.0, "pageY": 0.0, "clientWidth": 100.0 } })),
                    "Page.captureScreenshot" => {
                        shots += 1;
                        let n = 100 * dpr_shot;
                        Some(json!({ "data": png_frame(n, n, |x, y| {
                            if (10 * dpr_shot..40 * dpr_shot).contains(&x) && (20 * dpr_shot..30 * dpr_shot).contains(&y) { [200, 10, 10] } else { [0, 0, 0] }
                        }) }))
                    }
                    _ => None,
                };
                q.extend(tc.on_response(c.followup, res.as_ref(), now));
            }
            shots
        };
        // The frame's shot comes back at DPR 1: nothing is encoded yet.
        let cmds = tc.on_frame(&p, 10);
        assert_eq!(answer(&mut tc, cmds, 1, 10), 1);
        assert!(tc.take_frames().is_empty());
        assert_eq!(tc.shots_rejected, 1);
        // No new frame: the next tick shoots again, now at device scale.
        let cmds = tc.tick(20);
        assert_eq!(answer(&mut tc, cmds, 2, 20), 1, "shot again");
        let f = tc.take_frames();
        assert_eq!(f.len(), 1);
        assert!(f[0].bytes.chunks(3).all(|p| p == [200, 10, 10]), "pixels from the device-scale shot");
        assert!(tc.tick(30).is_empty(), "nothing left to shoot");
        // A change seen in the frame at 40 whose shot returns at 900 (a busy browser): the
        // pixels are stamped at 40, so a later mark is after them.
        let p2 = json!({ "data": png_frame(100, 100, |x, y| if (10..40).contains(&x) && (20..30).contains(&y) { [9, 9, 9] } else { [0, 0, 0] }), "sessionId": 1,
            "metadata": { "deviceWidth": 100.0, "deviceHeight": 100.0, "scrollOffsetX": 0.0, "scrollOffsetY": 0.0, "offsetTop": 0.0 } });
        let cmds = tc.on_frame(&p2, 40);
        let mut q: std::collections::VecDeque<TileCmd> = cmds.into();
        while let Some(c) = q.pop_front() {
            let now = if c.method == "Page.captureScreenshot" { 900 } else { 40 };
            let res = match c.method {
                "DOM.getBoxModel" => Some(quad(10.0, 20.0, 30.0, 10.0)),
                "Page.getLayoutMetrics" => Some(json!({ "cssVisualViewport": { "pageX": 0.0, "pageY": 0.0, "clientWidth": 100.0 } })),
                "Page.captureScreenshot" => Some(json!({ "data": png_frame(200, 200, |_, _| [7, 7, 7]) })),
                _ => None,
            };
            q.extend(tc.on_response(c.followup, res.as_ref(), now));
        }
        let f = tc.take_frames();
        assert_eq!((f.len(), f[0].now_ms), (1, 40), "stamped when the frame showed the change");
    }

    #[test]
    fn i420_is_bt601_limited_range() {
        let mut out = vec![0u8; 6];
        // 2x2: white, black, red, blue.
        rgb_to_i420(&[255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0, 255], 2, 2, &mut out);
        assert_eq!(&out[..4], &[235, 16, 82, 41]);
        assert_eq!((out[4], out[5]), (146, 151)); // 2x2 average (127.5, 63.75, 127.5): U 146.6, V 151.4
    }

    #[test]
    fn region_compare_fails_black_and_passes_same() {
        let rf: Vec<u8> = (0..64 * 64).flat_map(|i| if (i % 64) > 20 && (i / 64) > 20 && (i % 64) < 44 && (i / 64) < 44 { [150u8, 110, 60] } else { [0, 0, 0] }).collect();
        let same = compare_region(&rf, 64, 64, &rf, 64, 64).unwrap();
        assert!(same.ok() && same.ssim > 0.999, "{same:?}");
        let black = compare_region(&rf, 64, 64, &vec![0; 64 * 64 * 3], 64, 64).unwrap();
        assert!(!black.ok(), "a mostly-dark recording replayed all black must fail: {black:?}");
    }

    /// An element the page does not paint (a `visibility: hidden` view) has no pixels: what a crop
    /// at its box shows is whatever lies there. It gives no frames, not at a keyframe either;
    /// painted again, its next frame is a key frame.
    #[test]
    fn an_element_that_is_not_painted_gives_no_frames() {
        let mut tc = TileCapture::new(TileOpts { fps: 1000, ..Default::default() }, Box::new(RawFactory));
        let answer = |tc: &mut TileCapture, cmds: Vec<TileCmd>, painted: bool, now: u64| {
            let mut q: std::collections::VecDeque<TileCmd> = cmds.into();
            while let Some(c) = q.pop_front() {
                let res = match c.method {
                    "DOM.resolveNode" => Some(json!({ "object": { "objectId": "o1" } })),
                    "Runtime.callFunctionOn" => Some(json!({ "result": { "value": painted } })),
                    "DOM.getBoxModel" => Some(quad(0.0, 0.0, 10.0, 10.0)),
                    "Page.getLayoutMetrics" => Some(json!({ "cssVisualViewport": { "pageX": 0.0, "pageY": 0.0, "clientWidth": 100.0 } })),
                    _ => None,
                };
                q.extend(tc.on_response(c.followup, res.as_ref(), now));
            }
        };
        let frame = |tc: &mut TileCapture, v: u8, now: u64| {
            let p = json!({ "data": png_frame(100, 100, |_, _| [v, v, v]), "sessionId": 1,
                "metadata": { "deviceWidth": 100.0, "deviceHeight": 100.0, "scrollOffsetX": 0.0, "scrollOffsetY": 0.0, "offsetTop": 0.0 } });
            tc.on_frame(&p, now)
        };
        // The first frame is here before the element can be asked: it waits, never guesses.
        let resolve = tc.set_targets(&[Target { id: 1, backend: 1, video: false }], Some(5), 1.0, 0.0, 0);
        let early = frame(&mut tc, 9, 10);
        assert!(!early.iter().any(|c| c.method == "DOM.getBoxModel"));
        answer(&mut tc, resolve, false, 10);
        answer(&mut tc, early, false, 10);
        assert!(tc.take_frames().is_empty(), "hidden from the start");
        tc.on_keyframe(20);
        assert!(tc.take_frames().is_empty());
        for (v, painted, now, want) in [(50, true, 30, 1), (60, false, 40, 0), (70, false, 50, 0)] {
            let cmds = frame(&mut tc, v, now);
            answer(&mut tc, cmds, painted, now);
            let f = tc.take_frames();
            assert_eq!(f.len(), want, "at {now}");
            assert!(f.iter().all(|f| f.key && f.bytes.iter().all(|&b| b == v)));
        }
        tc.on_keyframe(60);
        assert!(tc.take_frames().is_empty(), "no key frame of a hidden element");
        let cmds = frame(&mut tc, 80, 70);
        answer(&mut tc, cmds, true, 70);
        let f = tc.take_frames();
        assert_eq!((f.len(), f[0].key), (1, true), "painted again: from a key frame");
    }

    #[test]
    fn keyframes_and_stop() {
        let mut tc = TileCapture::new(TileOpts { fps: 1000, ..Default::default() }, Box::new(RawFactory));
        tc.set_targets(&[Target { id: 1, backend: 1, video: false }], None, 1.0, 0.0, 0);
        feed(&mut tc, png_frame(100, 100, |_, _| [9, 9, 9]), 0.0, 0.0, (0.0, 0.0, 10.0, 10.0), 10);
        tc.take_frames();
        tc.on_keyframe(50);
        let f = tc.take_frames();
        assert_eq!((f.len(), f[0].key, f[0].now_ms), (1, true, 50));
        let cmds = tc.set_targets(&[], None, 1.0, 0.0, 60);
        assert_eq!(cmds[0].method, "Page.stopScreencast");
    }
}
