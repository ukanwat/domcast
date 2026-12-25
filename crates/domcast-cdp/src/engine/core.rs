use super::boot::{
    INTERACTION_BINDING, INTERACTION_JS, ISOLATED_WORLD, OBJECT_GROUP, READ_CANVAS_FN,
    READ_MEDIA_FN, READ_SHEET_FN, READ_TRANSITION_FN, READ_VALUE_FN, VERIFY_SHEET_FN,
};
use super::fonts::{DocKey, FontFiles, FontState, Request as FontRequest};
use super::diff::{diff_attrs, diff_subtree_into, diff_trees, find, find_mut};
use super::ids::{MAIN, NodeIds};
use super::mirror::{Kind, Mirror, SerializeCtx, walk_pushed};
use super::sink::{ArchiveSink, EventSink};
use crate::assets::{absolutize_css_urls, decode_data_url, infer_mime};
use base64::Engine;
use domcast_format::{
    AudEvent, ColorScheme, CssEvent, CssOp, DcastEvent, DcastMeta, DomNode, EventPayload, FrameSnapshot,
    InpEvent, InputState, KfEvent, Locator, LogEvent, MediaEvent, MediaKind, LogLevel, MarkEvent, MarkerEntry, MutEvent, Namespace, NavEvent,
    NavKind, NetEvent, PageEntry, PtrEvent, PtrKind, ScrEvent, ScrollbarKind, Scrollbars, SelEvent, StyleSheetRecord,
    TileEvent, TopLayerKind, TopLayerState, Transition, Viewport, VpEvent,
};
use domcast_tiles::{Target, TileCapture, TileCmd, TileFollowup};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Mime of a tile access unit asset (a single coded frame; the event's `codec` names the codec).
const TILE_MIME: &str = "video/x-dcast-tile";
/// Asset type of an `aud` run: length-prefixed (u16 LE) Opus packets.
pub const AUD_MIME: &str = "audio/x-dcast-opus";

/// Synthetic event a transport emits when it dropped CDP events (e.g. a lagging channel).
/// With state-based capture it is just another "something changed" trigger.
pub const RESYNC_EVENT: &str = "Domcast.resync";

/// How soon a change is read after Chrome reports it: reads start at the host's
/// [`RecorderEngine::tick`] when something is dirty, so the tick interval bounds the wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadPacing {
    /// How often the native host calls [`RecorderEngine::tick`].
    pub tick_ms: u64,
}

impl ReadPacing {
    /// Recordings.
    pub const RELAXED: Self = Self { tick_ms: 50 };
    /// Someone is watching the result of their own input: a change waits at most a few ms.
    pub const INTERACTIVE: Self = Self { tick_ms: 4 };
}

impl Default for ReadPacing {
    fn default() -> Self {
        Self::RELAXED
    }
}

/// Longest reads stay paused without being resumed (see `set_reads_paused`).
const PAUSE_LEASE_MS: u64 = 1000;

/// Before a document's first keyframe, a full read repeats at least this often (readiness).
/// After it, the heartbeat is a round-robin of bounded chunks: it catches what no event reports (values set by
/// script, media sources) and checks the event-driven path (drift).
const HEARTBEAT_MS: u64 = 1000;
/// The computed styles a state read's `DOMSnapshot` asks for: content-visibility, then the four
/// font properties of a text run's font request (read in this order by `FontState::on_snapshot`).
const SNAPSHOT_STYLES: [&str; 5] = ["content-visibility", "font-family", "font-weight", "font-style", "font-stretch"];
/// Dirty stylesheets re-read per tick (the rest wait for the next ticks).
const SHEET_READS_PER_TICK: usize = 4;
/// Largest heartbeat chunk (nodes): the most a subtree read can wait behind a heartbeat.
const HEARTBEAT_CHUNK_NODES: usize = 2000;
/// A change that waited longer than this for its read is reported (`ReadStats::late_reads`):
/// states in between were coalesced away and the recording fails its self-check.
pub const LAG_BOUND_MS: u64 = 500;
/// Live values read per subtree read (`input`, `select`, `img`, scrollers, ...); the rest
/// wait for the next read.
const VALUE_READS_PER_READ: usize = 64;
/// Depth bound of one structure read: Chrome cannot serialize deeper responses (its CBOR->JSON
/// converter has a nesting limit), so deeper subtrees are read in further chunks and grafted.
const READ_DEPTH: u32 = 100;

/// Recording options shared by every host. `cdp_endpoint`, `target` and `headless` are only
/// read by the native launcher/attacher; the engine ignores them.
#[derive(Debug, Clone)]
pub struct RecordOpts {
    /// URL to navigate the recorded page to; `None` records the page as it is.
    pub url: Option<String>,
    pub cdp_endpoint: Option<String>,
    /// Page target to attach to on `cdp_endpoint`: exact target id or URL/title substring.
    pub target: Option<String>,
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub dpr: f64,
    pub color_scheme: ColorScheme,
    /// Override the page's viewport/DPR/color scheme. Off keeps an attached tab exactly as the
    /// user sees it (the recorded viewport is then measured).
    pub emulate: bool,
    pub trace: bool,
    pub keyframe_interval_ms: u64,
    pub canvas_fps: u32,
    /// Capture pixel-only elements (canvas, video without a fetchable source) as video tiles
    /// from the engine's screencast. Needs an encoder: built in natively, injected with
    /// [`RecorderEngine::enable_tiles`] elsewhere. Replaces the `can` snapshots.
    pub tiles: bool,
    pub headless: bool,
    /// Record the browser's error page when the main-frame navigation fails (otherwise the
    /// failure ends the recording; see [`RecorderEngine::navigation_error`]).
    pub allow_error_pages: bool,
    pub read_pacing: ReadPacing,
    /// Animate wheel scrolling in a launched browser (Chrome's default). Off makes each wheel
    /// input land at its final offset at once, so a state read never sees a scroll mid-way.
    pub smooth_scroll: bool,
    /// The browser draws no scrollbars at all (`--hide-scrollbars`). Only a host that launched
    /// the browser knows this; the native recorder sets it when it launched one headless.
    pub hidden_scrollbars: bool,
    /// Answer the page's JS dialogs (alert and beforeunload accepted, confirm and prompt
    /// dismissed). Off by default: the recorder observes, and whoever drives the page (a user,
    /// an agent, a script, a live controller) answers its dialogs, exactly as without domcast;
    /// reads simply wait while one is open. Only for unattended runs with no driver.
    pub answer_dialogs: bool,
    /// Live: the bits/s pixel tiles may take, kept current by the stream from its viewers'
    /// links (`domcast_stream::LiveStream::media_budget`). Tiles are then real-time tracks
    /// (every compositor frame, constant rate, size fitted to the rate); `None` records them at
    /// constant quality for a file.
    pub tile_budget: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    /// A launched browser plays its sound into this PulseAudio sink (the host captures it, see
    /// [`RecorderEngine::audio`]); `None` mutes it.
    pub audio_sink: Option<String>,
    /// Pack the platform fonts the page's text is rendered with (SCHEMA.md §3.3), so a replay
    /// lays text out with the recorded browser's fonts. Only a host on the browser's machine can
    /// read them: the native recorder does when it launched the browser. Off: replays resolve
    /// platform font names against the viewer's own fonts.
    pub platform_fonts: bool,
}

impl Default for RecordOpts {
    fn default() -> Self {
        Self {
            url: None,
            cdp_endpoint: None,
            target: None,
            viewport_w: 1280,
            viewport_h: 800,
            dpr: 1.0,
            color_scheme: ColorScheme::Light,
            emulate: true,
            trace: false,
            keyframe_interval_ms: 5000,
            canvas_fps: 5,
            tiles: true,
            headless: true,
            allow_error_pages: false,
            read_pacing: ReadPacing::RELAXED,
            smooth_scroll: true,
            hidden_scrollbars: false,
            answer_dialogs: false,
            tile_budget: None,
            audio_sink: None,
            platform_fonts: true,
        }
    }
}

/// Which structure read a chunked (depth-bounded) read belongs to.
#[derive(Debug, Clone, PartialEq)]
pub enum Slot {
    PageA,
    ChildA(String),
    ChildB(String),
    /// A dirty subtree of the page, read on its own (`DOM.describeNode`).
    Tree(u32),
}

impl Slot {
    fn session(&self) -> Option<&str> {
        match self {
            Slot::ChildA(s) | Slot::ChildB(s) => Some(s),
            _ => None,
        }
    }
}

/// What an interaction-handle resolution is for.
#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    /// Focus moved; `fv` once its `:focus-visible` state is read.
    Focus { fv: Option<bool> },
    SelAnchor { ao: usize, fo: usize, focus_handle: u64 },
    SelFocus { anchor: u32, ao: usize, fo: usize },
    Mark { name: String, label: Option<String>, sel: Option<String>, data: Option<Value> },
    /// An input / scroll interaction: the node's live values are read next.
    Values,
    /// A media element reported a playback event (`k`).
    Media { k: MediaKind },
    /// A pointer down / up / click on the reported target; `kb`: no pointer (keyboard or
    /// `element.click()`), so the coordinates are the target's centre.
    Ptr { k: PtrKind, x: f64, y: f64, kb: bool },
}

/// What the engine wants done with the result of a [`CdpCommand`].
#[derive(Debug, Clone, PartialEq)]
pub enum Followup {
    /// Result is not needed.
    Ignore,
    FrameTree,
    /// `Page.navigate` result: `errorText` = the navigation failed.
    Navigate,
    /// Attaching to a page as it is: has it painted already?
    Painted,
    /// Full read, last step: structure (`DOM.getDocument`). Values are read just before it;
    /// anything changing after is reported by DOM events and re-read as a subtree.
    StructureA,
    /// State read, step 2: live values (`DOMSnapshot.captureSnapshot`).
    Values,
    /// State read, step 3: window scroll and viewport (`Page.getLayoutMetrics`).
    Metrics,
    /// Reserved vertical scrollbar gutter in the page layout (0 = none: overlay/hidden
    /// scrollbars without `scrollbar-gutter`).
    Scrollbar,
    /// State read, step 5: which custom-element tags are undefined in the page's registry.
    Defined,
    /// Child frame (out-of-process iframe) state read on its session: structure, values,
    /// structure again.
    ChildA { session: String },
    ChildValues { session: String },
    ChildB { session: String },
    /// A subtree cut off by the depth bound, read with `DOM.describeNode` for `slot`.
    Expand { slot: Slot },
    TopLayer,
    /// Sheet source text (`CSS.getStyleSheetText`).
    SheetSource { sheet: String },
    /// Sheet owner resolved; `verify` = source text to check against the live CSSOM.
    SheetObject { sheet: String, index: Option<usize>, verify: Option<String> },
    SheetVerify { sheet: String, source: String },
    /// CSSOM text of a mutated sheet.
    SheetRules { sheet: String },
    /// `also`: the URLs the request was redirected from (the same bytes, see `redirected_from`).
    ResponseBody { url: String, also: Vec<String>, mime: Option<String>, res_type: String },
    /// Resource sweep of the page (`session: None`) or of a child frame session.
    ResourceTree { session: Option<String> },
    /// The bytes the renderer still holds of `res`, listed when the page was at document `doc_gen`.
    ResourceContent { res: Resource, doc_gen: u64 },
    /// The bytes of `res` from the browser's own loader: a stream, then its chunks (see
    /// [`RecorderEngine::load_resource`]).
    ResourceLoad { res: Resource },
    ResourceChunk { res: Resource, stream: String, bytes: Vec<u8> },
    Pointer { t: u64, k: PtrKind, x: f64, y: f64 },
    /// Re-read of what is under a still pointer (after a scroll or mutation, or moves made while
    /// a probe was in flight): a `ptr` with the hover chain if it changed.
    Hover { t: u64 },
    /// Target box: element-relative offsets (`center`: also the event's coordinates).
    PointerBox { t: u64, event: Box<PtrEvent>, center: bool },
    /// Accessibility role/name of a click target (`Accessibility.getPartialAXTree`).
    PointerAx { t: u64, event: Box<PtrEvent> },
    Take { t: u64, purpose: Purpose },
    /// `DOM.querySelector` for a marker's target (`mark`: `Purpose::Mark`), then its node.
    MarkQuery { t: u64, mark: Purpose },
    MarkNode { t: u64, mark: Purpose },
    /// Playback state of a media element reported by an event (then its node id).
    MediaEventState { t: u64, k: MediaKind, object: String },
    MediaNode { t: u64, k: MediaKind, state: Value },
    /// Playback state read for a known media element (`DOM.resolveNode`, then the read).
    MediaObject { id: u32, t: u64 },
    MediaRead { id: u32, t: u64, k: MediaKind },
    /// `:focus-visible` of a newly focused element (then its node id).
    FocusVisible { t: u64, object: String },
    Node { t: u64, purpose: Purpose },
    /// Subtree read: a dirty subtree (`DOM.describeNode`, chunked like full reads).
    Subtree { root: u32 },
    /// Subtree read: a node whose own attributes / text changed (`describeNode` depth 0).
    NodeContent { id: u32 },
    /// Subtree read: the box of a `content-visibility: auto` element (`DOM.getBoxModel`); its
    /// size changes with what renders (a scroll or a change elsewhere), not only with its subtree.
    BoxSize { id: u32 },
    /// A CSS transition's element in the isolated world, then its values (keyframes) and timing.
    TransObject { tr: Box<Transition>, name: String },
    TransRead { tr: Box<Transition> },
    /// A `<video>` in the isolated world, then its computed box styles.
    /// DOM agent node ids of the document's `<head>` and its `<video>`s (`ids`), for their
    /// computed styles.
    VideoStyleNodes { ids: Vec<u32> },
    /// The `<head>`'s computed style: what an element gets from no rule of its own.
    StyleDefaults,
    VideoStyleRead { id: u32 },
    /// Subtree read, end of the structure phase (`Page.getLayoutMetrics`).
    SubtreeStructureDone,
    /// Live values of one node (`DOM.resolveNode` in the isolated world, then a property read).
    ValueObject { id: u32 },
    ValueRead { id: u32 },
    /// One read of the live values of every node in `ids` (handles already resolved).
    ValueBatch { ids: Vec<u32> },
    /// Which of `tags` (new custom elements seen by a subtree read) are undefined.
    DefinedTags { tags: Vec<String> },
    /// Subtree read, end of the values phase (scrollbar gutter): the diff is emitted.
    SubtreeDone,
    CanvasObject { id: u32 },
    CanvasData { id: u32 },
    /// Pixel tile capture (`domcast-tiles`).
    Tile(TileFollowup),
    /// Platform fonts: DOM agent ids of one element per new font request, then the faces the
    /// engine rendered its text with (`CSS.getPlatformFontsForNode`). All of one session.
    FontNodes { doc_gen: u64, session: Option<String>, reqs: Vec<(DocKey, FontRequest)> },
    FontsOf { doc_gen: u64, doc: DocKey, req: FontRequest },
    /// The text runs' font requests after a subtree read added nodes (`DOMSnapshot`, font
    /// properties only), so new text gets its faces without waiting for a full read.
    FontSnapshot { doc_gen: u64 },
}

/// A CDP command the host must send through its transport, then feed the result back via
/// [`RecorderEngine::handle_response`].
#[derive(Debug, Clone)]
pub struct CdpCommand {
    /// Target session: `None` = the recorded page, else an auto-attached child session.
    pub session: Option<String>,
    pub method: String,
    pub params: Value,
    pub followup: Followup,
    /// A failure must abort the recording (otherwise it is ignored).
    pub required: bool,
    /// Sent together with the pipelined commands next to it: they read one state and none
    /// needs another's answer, so the page answers them in one turn instead of one round trip
    /// (and one wait behind the page's own tasks) each. Answers are still handled in order.
    pub pipelined: bool,
}

impl CdpCommand {
    fn new(method: &str, params: Value, followup: Followup) -> Self {
        Self {
            session: None,
            method: method.to_string(),
            params,
            followup,
            required: false,
            pipelined: false,
        }
    }

    fn required(mut self) -> Self {
        self.required = true;
        self
    }

    fn pipelined(mut self) -> Self {
        self.pipelined = true;
        self
    }

    /// Reads page state (its answer is handled): dead with the document it reads. Commands
    /// whose answer is ignored are effects (e.g. starting the screencast), not reads.
    pub fn reads_document(&self) -> bool {
        !matches!(self.followup, Followup::Ignore | Followup::Tile(TileFollowup::Ignore))
    }

    fn on(mut self, session: Option<&str>) -> Self {
        self.session = session.map(|s| s.to_string());
        self
    }

    /// Reads asset bytes only (no page state): may run off the event loop. Platform font reads
    /// too: they only add font faces, and they wait for the page's layout (a JS dialog holds it),
    /// which must never hold the tick that reports the dialog.
    pub fn is_asset_read(&self) -> bool {
        matches!(
            self.followup,
            Followup::ResponseBody { .. }
                | Followup::ResourceTree { .. }
                | Followup::ResourceContent { .. }
                | Followup::FontSnapshot { .. }
                | Followup::FontNodes { .. }
                | Followup::FontsOf { .. }
        )
    }

    /// Asks the browser's loader for a resource (it may come from the network, so it takes as
    /// long as it takes): runs next to every other read, never before one.
    pub fn is_resource_load(&self) -> bool {
        matches!(self.followup, Followup::ResourceLoad { .. })
    }

    /// Reads a stylesheet's text or rules (no tree state): may run off the event loop and the
    /// tick. Its result marks what shows the sheet for the next state read.
    pub fn is_sheet_read(&self) -> bool {
        matches!(
            self.followup,
            Followup::SheetSource { .. } | Followup::SheetObject { .. } | Followup::SheetVerify { .. } | Followup::SheetRules { .. }
        )
    }
}

/// Cost, consistency and latency of state reads. Full reads are `getDocument` +
/// `DOMSnapshot` + `getDocument`; subtree reads re-read only what DOM events marked dirty.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ReadStats {
    /// State reads begun, full and subtree (each read's index is this count when it began).
    pub started: u64,
    pub reads: u64,
    pub full_reads: u64,
    pub subtree_reads: u64,
    /// Time spent in full reads / in subtree reads.
    pub full_ms: u64,
    pub subtree_ms: u64,
    /// Longest time a change waited between its event and the start of its read.
    pub max_lag_ms: u64,
    /// Reads whose oldest change waited longer than [`LAG_BOUND_MS`].
    pub late_reads: u64,
    pub lag_bound_ms: u64,
    /// Full reads that found structure the event-driven reads had missed (corrected there).
    pub drift: u64,
    /// Child frames given up as unreadable (a read on their session failed); each shows as
    /// unavailable until it attaches again.
    pub unreadable_frames: u64,
    /// Child-frame reads whose structure changed between their two `getDocument` calls
    /// (retried once).
    pub retries: u64,
    pub total_ms: u64,
    pub max_ms: u64,
    pub last_ms: u64,
    pub last_nodes: usize,
    pub keyframes: u64,
    pub mutations: u64,
}

#[derive(Debug, Clone)]
struct Sheet {
    num: u32,
    /// Owner element: its target's frame and `backendNodeId`, and its node id once a structure
    /// read has seen it (CSS events can name an owner before any read does).
    owner_key: Option<(String, u64)>,
    owner: Option<u32>,
    constructed: bool,
    source_url: String,
    disabled: bool,
    text: Option<String>,
    /// Changed through the CSSOM (`CSS.styleSheetChanged`): its source text is stale.
    mutated: bool,
    /// Child session the sheet lives in (`None` = page).
    session: Option<String>,
}

/// A report about a page node no structure read has seen yet. Only structure reads hand out
/// node ids (in document order), so a report that races them never decides an id: it waits
/// for the read that sees its node, and is dropped if none does.
struct Deferred {
    backend: u64,
    /// Structure reads left to wait.
    reads: u8,
    msg: DeferredMsg,
}

enum DeferredMsg {
    Animation(Value, u64),
    Response(Followup, Value, u64),
}

/// How many structure reads a deferred report waits for, and how many wait at most.
const DEFER_READS: u8 = 3;
const DEFER_MAX: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
enum KfReason {
    NewDocument,
    Refresh,
}

/// A resource a renderer lists as loaded (`Page.getResourceTree`).
#[derive(Debug, Clone, PartialEq)]
pub struct Resource {
    /// Child session of the frame that loaded it (`None` = the page's).
    session: Option<String>,
    frame: String,
    url: String,
    /// `Network.ResourceType`.
    kind: String,
    mime: String,
    /// Size of its decoded body.
    size: u64,
}

struct NetPending {
    method: String,
    url: String,
    start: f64,
    status: u16,
}

/// Values a state read carries besides structure (from `DOMSnapshot` / layout metrics).
#[derive(Default, Clone, PartialEq)]
struct Values {
    inputs: BTreeMap<u32, InputState>,
    current_src: HashMap<u32, String>,
    /// `<video>`/`<audio>` currentSrc (any scheme; blob/MSE sources are not fetchable).
    media_src: HashMap<u32, String>,
    el_scroll: BTreeMap<u32, (f64, f64)>,
    /// Box size of every `content-visibility: auto` element (engine layout; see `FrameSnapshot::sizes`).
    sizes: BTreeMap<u32, (f64, f64)>,
}

/// What the timeline currently shows (the diff base).
struct Shown {
    root: u32,
    /// The main-frame document generation it belongs to (see `doc_gen`).
    doc_gen: u64,
    tree: DomNode,
    inputs: BTreeMap<u32, InputState>,
    el_scroll: BTreeMap<u32, (f64, f64)>,
    sizes: BTreeMap<u32, (f64, f64)>,
    anims: BTreeMap<(u32, String), (f64, f64)>,
    trans: BTreeMap<(u32, String), Transition>,
    vstyle: BTreeMap<u32, String>,
    fonts: Option<String>,
    /// The frames' ones, by `#f` node (`tree` holds none).
    frame_fonts: BTreeMap<u32, String>,
    webfonts: Vec<String>,
    win_scroll: (f64, f64),
    top_layer: Vec<TopLayerState>,
    vp: Viewport,
}

/// Where the next state read must look, from DOM events (principle: events say *where*).
#[derive(Default)]
struct Dirty {
    /// Time of the oldest unread change.
    since: Option<u64>,
    /// Read everything (new document, resync, unknown node).
    full: bool,
    /// Subtrees to re-read (structure changed below them).
    trees: BTreeSet<u32>,
    /// Nodes whose own attributes / text changed.
    nodes: BTreeSet<u32>,
    /// Nodes whose live values (value, checked, scroll offsets, currentSrc) may have changed.
    values: BTreeSet<u32>,
    /// Subtrees to serialize again without a read (sheet text, out-of-process frame content).
    reserialize: BTreeSet<u32>,
    /// Out-of-process frames (child sessions) to read again.
    children: BTreeSet<String>,
    /// Something outside the tree changed (top layer, window scroll, viewport).
    other: bool,
}

impl Dirty {
    fn is_empty(&self) -> bool {
        !self.full
            && !self.other
            && self.trees.is_empty()
            && self.nodes.is_empty()
            && self.values.is_empty()
            && self.reserialize.is_empty()
            && self.children.is_empty()
    }
}

/// A subtree read in flight: re-reads the dirty subtrees and nodes, then the live values of
/// value-bearing nodes among them. Stamped at its start, the earliest moment its state holds.
struct SubtreeRead {
    /// The read's index (`ReadStats::started` when it began).
    index: u64,
    /// The main-frame document generation when it began: a read that a new document's commit
    /// overtook reads (part of) that document, which only its keyframe may show.
    doc_gen: u64,
    started: u64,
    roots: Vec<u32>,
    parts: Vec<(u32, Mirror)>,
    nodes: Vec<(u32, Value)>,
    /// Nodes whose own content was re-read.
    content: Vec<u32>,
    values: Vec<u32>,
    reserialize: BTreeSet<u32>,
    child_queue: Vec<String>,
    children: HashMap<String, (Mirror, Option<Value>)>,
    /// A heartbeat chunk: nothing was marked dirty, so what it finds changed is checked for
    /// drift.
    heartbeat: bool,
}

struct ReadInFlight {
    /// The read's index (`ReadStats::started` when it began).
    index: u64,
    /// The main-frame document generation when it began.
    doc_gen: u64,
    started: u64,
    values: Option<Value>,
    /// Consistent structure waiting for the child reads and the `:defined` query.
    accepted: Option<Mirror>,
    /// Child sessions still to read, and the child states read so far (by frame id).
    child_queue: Vec<String>,
    children: HashMap<String, (Mirror, Option<Value>)>,
    /// Started with nothing pending (a heartbeat): structure it finds changed is drift.
    heartbeat: bool,
}

/// Sans-IO, state-based recorder. CDP events are only *triggers*; the recorded timeline comes
/// from atomic state reads: `DOM.getDocument(pierce)` (structure) + `DOMSnapshot` (live values),
/// verified consistent by a second `getDocument`. Keyframes serialize a state; mutations are
/// the diff between successive states keyed by node id (`ids`: the engine's, never Chrome's). No clock, runtime, network or
/// filesystem: the host passes `now_ms` everywhere.
pub struct RecorderEngine<S: EventSink = ArchiveSink> {
    sink: S,
    opts: RecordOpts,
    created_at: String,
    epoch: u32,
    last_t: u64,
    pre_kf: Vec<DcastEvent>,
    last_emit_t: u64,
    /// The media track's latest time (tile frames, sound): see [`Self::emit_media`].
    last_media_t: u64,
    /// When the shown document's timeline starts (its `nav`): media is never stamped before it.
    page_t: u64,
    /// Videos playing their own sound (playing, not muted, volume above 0): their tile frames
    /// say so (`snd`), and only those wait for the sound's clock in a player.
    sounding: HashSet<u32>,
    origin_t: Option<u64>,
    /// Clips what the file and the stream hold to the format's DOM depth (SCHEMA.md §1).
    depth: domcast_format::DepthClamp,
    pages: Vec<PageEntry>,
    markers: Vec<MarkerEntry>,

    /// Latest accepted state.
    mirror: Mirror,
    values: Values,
    /// Running CSS animations by (element, name): (start in recording ms, rate), from
    /// the engine's Animation domain; rate 0 = paused at `start` ms. Keys by animation id.
    anims: BTreeMap<(u32, String), (f64, f64)>,
    anim_keys: HashMap<String, (u32, String)>,
    /// Latest CSS transition per (element, property), values read from the engine.
    trans: BTreeMap<(u32, String), Transition>,
    /// When the page last reported a scroll not yet read, and the reported time the read in flight
    /// covers: scroll offsets are stamped when the scroll happened, not when they were read.
    scroll_t: Option<u64>,
    read_scroll_t: Option<u64>,
    /// Computed box styles of each `<video>` (`FrameSnapshot::vstyle`), read in the isolated world.
    vstyle: BTreeMap<u32, String>,
    win_scroll: (f64, f64),
    measured_vp: Option<Viewport>,
    /// Vertical scrollbar width in the page layout (0 = overlay/hidden).
    scrollbar_w: Option<u32>,
    top_layer: Vec<TopLayerState>,
    /// Attached child targets (out-of-process iframes): session -> frame id.
    child_sessions: BTreeMap<String, String>,
    /// Latest state of each child frame document, by frame id (ids remapped).
    child_frames: HashMap<String, Mirror>,
    /// The `.dcast` node id space (see `ids`).
    ids: NodeIds,
    deferred: Vec<Deferred>,
    /// Custom-element tags not defined in the page's registry (state for `:defined`).
    undefined_tags: HashSet<String>,
    /// Custom-element tags whose definedness is known.
    known_tags: HashSet<String>,
    drift_check: bool,
    /// The current document was read but is not ready for its first keyframe yet.
    awaiting_ready: bool,
    /// A painted new document's read that waits only for the texts of sheets being read for
    /// the first time: (read index, read start, document generation). It becomes the keyframe
    /// once they are in; a read is never thrown away for sheets (a loading page keeps adding
    /// them, and each new read found more).
    held_kf: Option<(u64, u64, u64)>,
    /// The JS dialog the page shows (`Page.javascriptDialogOpening`): browser UI, not DOM.
    dialog: Option<Value>,
    /// A readiness signal (load, fonts, first sheets, the timeout) asks for the read that can
    /// show the document. Not a change: once the document is shown it is moot, so it never puts
    /// a full read in front of the changes that follow the first keyframe.
    ready_kick: bool,
    shown: Option<Shown>,
    read: Option<ReadInFlight>,
    subtree: Option<SubtreeRead>,
    /// Main-frame document generation: +1 at every committed main-frame navigation. A new
    /// document is a new generation even when its node ids repeat the old one's (a cross-site
    /// navigation swaps renderer processes, whose backend node ids start over).
    doc_gen: u64,
    /// The generation of the full read being accepted.
    accepting_gen: u64,
    /// Read pauses held (see `set_reads_paused`) and when the oldest began: a lease.
    pauses: u32,
    pause_since: u64,
    /// The host asked for a read although nothing is marked dirty.
    read_requested: bool,
    /// A structure being completed chunk by chunk: slot, partial state, chunks in flight.
    building: Option<(Slot, Mirror, usize)>,
    /// Heartbeat units still to verify in this cycle (popped from the end).
    hb_queue: Vec<u32>,
    /// Earliest time of the next heartbeat chunk, and the spacing within the current cycle.
    hb_next: u64,
    hb_gap: u64,
    /// Child-frame read in progress: attempt, first structure hash, snapshot values.
    child_attempt: u8,
    child_first_hash: Option<u64>,
    child_values: Option<Value>,
    dirty: Dirty,
    /// DOM agent `nodeId` -> `backendNodeId` of the page (valid since the last `getDocument`).
    node_ids: HashMap<u64, u64>,
    /// The ids bound before the last `getDocument` (events still in flight use them; node ids
    /// are monotonic, so the two never collide).
    prev_node_ids: HashMap<u64, u64>,
    /// Events produced while a read is in flight; emitted after the read's own events so the
    /// timeline stays ordered (reads are stamped at their start).
    held: Vec<DcastEvent>,
    last_full_end: u64,
    last_full_ms: u64,
    stats: ReadStats,
    kf_count: u32,
    last_kf_t: u64,
    muts_since_kf: u32,
    /// Adopted stylesheet lists changed: the player only takes new constructed sheets in a kf.
    kf_due: bool,
    top_dirty: bool,

    /// The remote browser has painted the current top document (`firstPaint` or
    /// `firstContentfulPaint`, or it stopped loading without one): it is ready for its first
    /// keyframe, as a browser shows it. Stylesheets and fonts follow as assets; the player
    /// holds the frame until its render-blocking closure is there.
    painted: bool,
    /// The top document's loader, so a late lifecycle event of the previous one is not taken.
    top_loader: String,

    top_frame_id: Option<String>,
    iso_ctx: Option<i64>,
    nav_url: String,
    /// The top document's URL after a same-document navigation (pushState, fragment); `None`
    /// from its load on.
    same_doc_url: Option<String>,
    focus: Option<u32>,
    focus_visible: Option<bool>,
    /// The hover chain and pressed element as last stated (re-stated after every keyframe).
    hover: Vec<u32>,
    pressed: Option<u32>,
    last_ptr: (f64, f64),
    /// A hit test of the pointer is in flight; `hover_stale`: what is under it may have changed
    /// since (it moved, the page scrolled or mutated), so it is read again when that one lands.
    hover_probe: u32,
    hover_stale: bool,
    ptr_seen: bool,

    sheets: HashMap<String, Sheet>,
    sheet_by_owner: HashMap<u32, String>,
    sheets_reading: HashSet<String>,
    sheets_dirty: HashSet<String>,
    next_sheet_num: u32,

    canvas_hash: HashMap<u32, String>,
    /// Latest playback state of each synced media element (sampled at `t`).
    media: HashMap<u32, (u64, MediaEvent)>,
    /// Media elements to sample again (time due): just discovered, or settling after pause/seek.
    media_due: HashMap<u32, u64>,
    last_media_sample: u64,
    /// `currentSrc` of media elements, from their playback reads.
    media_src_read: HashMap<u32, String>,
    /// Media elements read at least once.
    media_seen: HashSet<u32>,
    /// Latest frame of each canvas (asset key, width, height), re-stated after keyframes.
    canvas_latest: HashMap<u32, (String, u32, u32)>,
    canvas_inflight: usize,
    last_canvas_t: u64,
    last_release_t: u64,
    /// The `<head>`'s computed style (see `Followup::StyleDefaults`).
    style_defaults: HashMap<String, String>,
    /// Isolated-world handles of value-bearing nodes (in [`OBJECT_GROUP`]; dropped with it).
    value_objs: HashMap<u32, String>,
    tiles: Option<TileCapture>,
    tile_cmds: Vec<CdpCommand>,
    /// Platform fonts of the page's documents (SCHEMA.md §3.3).
    fonts: FontState,
    /// The web font families loaded in this document, from the last read (SCHEMA.md §3.3).
    webfonts: Vec<String>,
    /// The last subtree read added elements (see `font_snapshot_cmd`).
    elements_added: bool,

    captured: HashSet<String>,
    /// Renderers (`None` = the page's, else a child session) that hold resources no network
    /// event of ours reported: read at the next tick.
    sweep: BTreeSet<Option<String>>,
    /// Requests (`session|id`) whose start was reported to us.
    requested: HashSet<String>,
    /// Resources the page loaded whose bytes could not be had, and why.
    lost: BTreeMap<String, String>,
    /// Media the page had not loaded to its end, by the size it had: no file to pack (yet).
    unfinished: HashMap<String, u64>,
    /// The next full read must use `DOM.getDocument` (first read, new document, resync).
    need_get_document: bool,
    /// The structure read being received came from `getDocument` (its node ids are current).
    ids_from_read: bool,
    /// Frames (page frames, and `session|frame` of child sessions) currently loading.
    loading_frames: HashSet<String>,
    /// The main-frame navigation failed (URL and reason).
    nav_error: Option<String>,
    /// Child sessions given up as unreadable (until they attach again).
    unreadable: HashSet<String>,
    /// URLs whose latest response was an error (the resource tree still lists their bodies).
    unsuccessful: HashSet<String>,
    pending_requests: HashMap<String, (String, Option<String>, String)>,
    /// The URLs a request was redirected from, by request: the page's URL for a resource is
    /// the one it asked for, so its bytes are kept under every URL of the chain.
    redirected_from: HashMap<String, Vec<String>>,
    net: HashMap<String, NetPending>,
}

struct Ctx<'a> {
    sheets: &'a HashMap<String, Sheet>,
    sheet_by_owner: &'a HashMap<u32, String>,
    current_src: &'a HashMap<u32, String>,
    undefined_tags: &'a HashSet<String>,
    children: &'a HashMap<String, Mirror>,
    vp: Viewport,
}

impl SerializeCtx for Ctx<'_> {
    fn owned_sheet_css(&self, id: u32) -> Option<String> {
        let sheet = self.sheets.get(self.sheet_by_owner.get(&id)?)?;
        if sheet.disabled {
            return Some(String::new());
        }
        sheet.text.clone()
    }

    fn sheet_nums(&self, ids: &[String]) -> Vec<u32> {
        ids.iter().filter_map(|s| self.sheets.get(s)).map(|s| s.num).collect()
    }

    fn current_src(&self, id: u32) -> Option<String> {
        self.current_src.get(&id).cloned()
    }

    fn frame_vp(&self) -> Viewport {
        self.vp.clone()
    }

    fn undefined_element(&self, tag: &str) -> bool {
        self.undefined_tags.contains(tag)
    }

    fn child_document(&self, frame_id: &str) -> Option<&Mirror> {
        self.children.get(frame_id)
    }
}

impl RecorderEngine<ArchiveSink> {
    /// Engine writing into an [`ArchiveSink`] (the `.dcast` file writer).
    pub fn new(opts: RecordOpts, created_at: impl Into<String>) -> Self {
        Self::with_sink(opts, created_at, ArchiveSink::new())
    }
}

impl<S: EventSink> RecorderEngine<S> {
    /// `created_at` is the RFC 3339 recording start time (the host owns the wall clock).
    pub fn with_sink(opts: RecordOpts, created_at: impl Into<String>, sink: S) -> Self {
        let tiles = if opts.tiles { native_tiles(opts.tile_budget.clone()) } else { None };
        let attach = opts.url.is_none();
        Self {
            sink,
            nav_url: opts.url.clone().unwrap_or_default(),
            same_doc_url: None,
            opts,
            created_at: created_at.into(),
            epoch: 0,
            last_t: 0,
            pre_kf: Vec::new(),
            last_emit_t: 0,
            last_media_t: 0,
            page_t: 0,
            sounding: HashSet::new(),
            origin_t: None,
            depth: Default::default(),
            pages: Vec::new(),
            markers: Vec::new(),
            mirror: Mirror::default(),
            values: Values::default(),
            anims: BTreeMap::new(),
            anim_keys: HashMap::new(),
            trans: BTreeMap::new(),
            scroll_t: None,
            read_scroll_t: None,
            vstyle: BTreeMap::new(),
            win_scroll: (0.0, 0.0),
            measured_vp: None,
            scrollbar_w: None,
            top_layer: Vec::new(),
            undefined_tags: HashSet::new(),
            known_tags: HashSet::new(),
            drift_check: false,
            awaiting_ready: false,
            held_kf: None,
            dialog: None,
            ready_kick: false,
            child_sessions: BTreeMap::new(),
            child_frames: HashMap::new(),
            ids: NodeIds::default(),
            deferred: Vec::new(),
            shown: None,
            read: None,
            subtree: None,
            doc_gen: 0,
            accepting_gen: 0,
            pauses: 0,
            pause_since: 0,
            read_requested: false,
            building: None,
            hb_queue: Vec::new(),
            hb_next: 0,
            hb_gap: 0,
            child_attempt: 0,
            child_first_hash: None,
            child_values: None,
            dirty: Dirty { full: true, since: Some(0), ..Default::default() },
            node_ids: HashMap::new(),
            prev_node_ids: HashMap::new(),
            held: Vec::new(),
            last_full_end: 0,
            last_full_ms: 0,
            stats: ReadStats { lag_bound_ms: LAG_BOUND_MS, ..Default::default() },
            kf_count: 0,
            last_kf_t: 0,
            muts_since_kf: 0,
            kf_due: false,
            top_dirty: true,
            painted: false,
            top_loader: String::new(),
            top_frame_id: None,
            iso_ctx: None,
            focus: None,
            focus_visible: None,
            hover: Vec::new(),
            pressed: None,
            last_ptr: (0.0, 0.0),
            hover_probe: 0,
            hover_stale: false,
            ptr_seen: false,
            sheets: HashMap::new(),
            sheet_by_owner: HashMap::new(),
            sheets_reading: HashSet::new(),
            sheets_dirty: HashSet::new(),
            next_sheet_num: 1,
            canvas_hash: HashMap::new(),
            canvas_latest: HashMap::new(),
            media: HashMap::new(),
            media_due: HashMap::new(),
            last_media_sample: 0,
            media_seen: HashSet::new(),
            media_src_read: HashMap::new(),
            canvas_inflight: 0,
            last_canvas_t: 0,
            last_release_t: 0,
            value_objs: HashMap::new(),
            style_defaults: HashMap::new(),
            tiles,
            tile_cmds: Vec::new(),
            fonts: FontState::default(),
            webfonts: Vec::new(),
            elements_added: false,
            captured: HashSet::new(),
            // Attaching to a page: what it already loaded.
            sweep: attach.then_some(None).into_iter().collect(),
            requested: HashSet::new(),
            lost: BTreeMap::new(),
            unfinished: HashMap::new(),
            unsuccessful: HashSet::new(),
            unreadable: HashSet::new(),
            nav_error: None,
            loading_frames: HashSet::new(),
            need_get_document: true,
            ids_from_read: false,
            pending_requests: HashMap::new(),
            redirected_from: HashMap::new(),
            net: HashMap::new(),
        }
    }

    pub fn opts(&self) -> &RecordOpts {
        &self.opts
    }

    pub fn sink(&self) -> &S {
        &self.sink
    }

    pub fn sink_mut(&mut self) -> &mut S {
        &mut self.sink
    }

    /// State-read cost/consistency counters.
    pub fn read_stats(&self) -> &ReadStats {
        &self.stats
    }


    /// Enables the engine domains, applies emulation and installs the isolated-world
    /// interaction reporter. Send in order, before [`Self::start_commands`].
    pub fn setup_commands(&self) -> Vec<CdpCommand> {
        let o = &self.opts;
        let mut cmds = vec![
            CdpCommand::new("Page.enable", json!({}), Followup::Ignore).required(),
            // `firstPaint` / `firstContentfulPaint`: when a new document is ready to show.
            CdpCommand::new("Page.setLifecycleEventsEnabled", json!({ "enabled": true }), Followup::Ignore),
            CdpCommand::new("Runtime.enable", json!({}), Followup::Ignore).required(),
            CdpCommand::new(
                "Network.enable",
                json!({ "maxResourceBufferSize": 50 * 1024 * 1024 }),
                Followup::Ignore,
            )
            .required(),
            CdpCommand::new("DOM.enable", json!({ "includeWhitespace": "all" }), Followup::Ignore)
                .required(),
            CdpCommand::new("CSS.enable", json!({}), Followup::Ignore).required(),
            // Animation timing is engine state the DOM doesn't carry (see `FrameSnapshot::anims`).
            CdpCommand::new("Animation.enable", json!({}), Followup::Ignore),
        ];
        if o.emulate {
            let scheme = match o.color_scheme {
                ColorScheme::Light => "light",
                ColorScheme::Dark => "dark",
            };
            cmds.push(CdpCommand::new(
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": o.viewport_w,
                    "height": o.viewport_h,
                    "deviceScaleFactor": o.dpr,
                    "mobile": false,
                }),
                Followup::Ignore,
            ));
            cmds.push(CdpCommand::new(
                "Emulation.setEmulatedMedia",
                json!({ "features": [{ "name": "prefers-color-scheme", "value": scheme }] }),
                Followup::Ignore,
            ));
        }
        cmds.push(
            CdpCommand::new(
                "Runtime.addBinding",
                json!({ "name": INTERACTION_BINDING, "executionContextName": ISOLATED_WORLD }),
                Followup::Ignore,
            )
            .required(),
        );
        cmds.push(
            CdpCommand::new(
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": INTERACTION_JS, "worldName": ISOLATED_WORLD, "runImmediately": true }),
                Followup::Ignore,
            )
            .required(),
        );
        // Out-of-process iframes are recorded as real DOM by the same engine on their own session.
        cmds.push(CdpCommand::new("Target.setAutoAttach", auto_attach_params(), Followup::Ignore));
        cmds.push(CdpCommand::new("Page.getFrameTree", json!({}), Followup::FrameTree));
        if o.url.is_none() {
            // Attaching to a page that may already be painted (the browser's own paint timing).
            cmds.push(CdpCommand::new(
                "Runtime.evaluate",
                json!({ "expression": "performance.getEntriesByType('paint').length > 0 || document.readyState === 'complete'", "returnByValue": true }),
                Followup::Painted,
            ));
        }
        cmds
    }

    /// Navigates to `opts.url` when set; otherwise the current document is recorded as is.
    pub fn start_commands(&self) -> Vec<CdpCommand> {
        self.opts
            .url
            .iter()
            .map(|url| {
                CdpCommand::new("Page.navigate", json!({ "url": url }), Followup::Navigate).required()
            })
            .collect()
    }

    /// Frames still loading (a document mid-navigation is not a consistent state to end on).
    pub fn loading_frames(&self) -> usize {
        self.loading_frames.len()
    }

    /// A main-frame navigation failed (DNS, connection, TLS, ...): the page shown is the
    /// browser's error page, not the requested document.
    pub fn navigation_error(&self) -> Option<&str> {
        self.nav_error.as_deref()
    }

    /// The top frame's isolated world (where page JS never runs), once it exists.
    pub fn isolated_context(&self) -> Option<i64> {
        self.iso_ctx
    }

    /// A state read (full or subtree) is in flight.
    pub fn read_in_flight(&self) -> bool {
        self.read.is_some() || self.subtree.is_some()
    }

    /// True once the first keyframe was emitted (the recording is replayable).
    pub fn has_keyframe(&self) -> bool {
        self.kf_count > 0
    }

    pub fn last_t_ms(&self) -> u64 {
        self.last_t
    }

    fn stamp(&mut self, now_ms: u64) -> u64 {
        self.last_t = self.last_t.max(now_ms);
        self.last_t
    }

    fn push(&mut self, t: u64, payload: EventPayload) {
        // What is under a still pointer can change without it moving.
        if matches!(payload, EventPayload::Mut(_) | EventPayload::Scr(_) | EventPayload::Kf(_)) {
            self.hover_stale |= self.ptr_seen;
        }
        if let EventPayload::Ptr(p) = &payload {
            if let Some(h) = &p.hover {
                self.hover.clone_from(h);
            }
            match p.k {
                PtrKind::Down => self.pressed = p.id,
                PtrKind::Up => self.pressed = None,
                _ => {}
            }
        }
        let ev = DcastEvent::new(t, payload);
        if self.read.is_some() || self.subtree.is_some() || self.scroll_t.is_some() || !self.held.is_empty() {
            // A read in flight is stamped at its start: its events go first. So is a reported
            // scroll the next read will stamp at its report time. And while anything is held,
            // so is what follows: an event never overtakes one pushed before it (a tile key frame
            // drained at a keyframe must not pass the delta encoded just before it).
            self.held.push(ev);
        } else {
            self.emit(ev);
        }
    }

    fn flush_held(&mut self) {
        self.flush_held_until(u64::MAX);
    }

    /// Emits held events stamped up to `t` (before a read's own events stamped `t`).
    fn flush_held_until(&mut self, t: u64) {
        let (mut due, rest): (Vec<DcastEvent>, Vec<DcastEvent>) = std::mem::take(&mut self.held).into_iter().partition(|e| e.t <= t);
        self.held = rest;
        due.sort_by_key(|e| e.t);
        for ev in due {
            self.emit(ev);
        }
    }

    /// Start times inside a payload (animations, transitions) on the timeline clock too. A paused
    /// animation's value is its current time, not a time on any clock.
    fn to_timeline(payload: &mut EventPayload, origin: u64) {
        let o = origin as f64;
        match payload {
            EventPayload::Kf(kf) => {
                for a in kf.frame.anims.iter_mut().filter(|a| a.3 != 0.0) {
                    a.2 -= o;
                }
                for tr in &mut kf.frame.trans {
                    tr.t -= o;
                }
            }
            EventPayload::Mut(m) => {
                for (_, _, a) in &mut m.anim {
                    if let Some((t, r)) = a.as_mut()
                        && *r != 0.0
                    {
                        *t -= o;
                    }
                }
                for tr in &mut m.tr {
                    tr.t -= o;
                }
            }
            _ => {}
        }
    }

    /// Hands an event to the sink on the timeline clock (t=0 at the first keyframe,
    /// non-decreasing). Before the first keyframe only marks and traces are kept.
    fn emit(&mut self, mut ev: DcastEvent) {
        // Script can build any depth; a DOM deeper than the format's limit is clipped here,
        // so the file and a live stream hold the same events.
        self.depth.event(&mut ev);
        let origin = match self.origin_t {
            Some(o) => o,
            None if matches!(ev.payload, EventPayload::Kf(_)) => {
                self.origin_t = Some(ev.t);
                Self::to_timeline(&mut ev.payload, ev.t);
                ev.t = 0;
                self.sink.on_event(ev);
                for mut early in std::mem::take(&mut self.pre_kf) {
                    early.t = 0;
                    self.sink.on_event(early);
                }
                return;
            }
            None => {
                if matches!(ev.payload, EventPayload::Mark(_) | EventPayload::Log(_) | EventPayload::Net(_)) {
                    self.pre_kf.push(ev);
                }
                return;
            }
        };
        ev.t = ev.t.saturating_sub(origin).max(self.last_emit_t);
        // A new document starts after the media already sent: those frames show the previous
        // page (at an equal `t` media follow state, so they would land on the new one).
        if let EventPayload::Nav(n) = &ev.payload
            && n.kind == NavKind::Load
        {
            if self.last_media_t >= ev.t && self.last_media_t > 0 {
                ev.t = self.last_media_t + 1;
            }
            self.page_t = ev.t;
            // The page starts where its `nav` is.
            if let Some(p) = self.pages.iter_mut().rfind(|p| p.epoch == n.epoch) {
                p.t = ev.t + origin;
            }
        }
        self.last_emit_t = ev.t;
        Self::to_timeline(&mut ev.payload, origin);
        self.sink.on_event(ev);
    }

    fn emit_asset(&mut self, key: String, mime: &str, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        // Live, the page's media files are not packed: its picture and sound are real-time
        // tracks (tiles, `aud`), so a file would only take the link from them.
        if self.live() && mime != TILE_MIME && mime != AUD_MIME && (mime.starts_with("video/") || mime.starts_with("audio/")) {
            return;
        }
        self.lost.remove(&key);
        self.sink.on_asset(&key, mime, bytes);
        self.captured.insert(key);
    }

    /// Anything may have changed: the next read is a full read.
    fn trigger(&mut self, now_ms: u64) {
        self.dirty.full = true;
        self.dirty.since.get_or_insert(now_ms);
    }

    /// The node id of DOM agent node `node_id`: `None` if the agent never pushed it,
    /// `Some(None)` if no structure read has seen it yet (it was inserted since, and its
    /// insertion marked an ancestor that was read).
    fn backend_of(&self, node_id: Option<u64>) -> Option<Option<u32>> {
        let n = node_id?;
        let b = self.node_ids.get(&n).or_else(|| self.prev_node_ids.get(&n)).copied()?;
        Some(self.ids.get(MAIN, b))
    }

    /// The children of DOM agent node `node_id` changed: re-read its subtree.
    fn mark_tree(&mut self, node_id: Option<u64>, now_ms: u64) {
        match self.backend_of(node_id) {
            Some(Some(id)) => {
                self.dirty.trees.insert(id);
                self.dirty.since.get_or_insert(now_ms);
            }
            Some(None) => {}
            // A node the agent reported but we never saw: only a full read is safe.
            None => self.trigger(now_ms),
        }
    }

    /// The attributes / text of DOM agent node `node_id` changed.
    fn mark_node(&mut self, node_id: Option<u64>, now_ms: u64) {
        match self.backend_of(node_id) {
            Some(Some(id)) => {
                self.dirty.nodes.insert(id);
                self.dirty.since.get_or_insert(now_ms);
            }
            Some(None) => {}
            None => self.trigger(now_ms),
        }
    }

    /// Records the `nodeId`s of nodes the DOM agent pushed, and asks it to push the children it
    /// left out: the agent only reports changes in nodes it has pushed.
    fn register_pushed(&mut self, node: &Value) -> Vec<CdpCommand> {
        let mut cut = Vec::new();
        let ids = &mut self.node_ids;
        walk_pushed(node, &mut |n, b| {
            ids.insert(n, b);
        }, &mut |n| cut.push(n));
        cut.into_iter().map(Self::push_children).collect()
    }

    fn push_children(node_id: u64) -> CdpCommand {
        CdpCommand::new(
            "DOM.requestChildNodes",
            json!({ "nodeId": node_id, "depth": READ_DEPTH, "pierce": true }),
            Followup::Ignore,
        )
        .pipelined()
    }

    /// Page DOM events say *where* the state changed; the next read re-reads just there.
    fn on_dom_event(&mut self, method: &str, p: &Value, now_ms: u64) -> Vec<CdpCommand> {
        let node = |k: &str| p.get(k).and_then(|n| n.as_u64());
        match method {
            // Pushes we requested (their content is read by the subtree reads).
            "DOM.setChildNodes" => {
                let nodes: Vec<Value> = p.get("nodes").and_then(|n| n.as_array()).cloned().unwrap_or_default();
                return nodes.iter().flat_map(|n| self.register_pushed(n)).collect();
            }
            "DOM.childNodeInserted" => {
                let cmds = p.get("node").map(|n| self.register_pushed(n)).unwrap_or_default();
                self.mark_tree(node("parentNodeId"), now_ms);
                return cmds;
            }
            "DOM.childNodeRemoved" => self.mark_tree(node("parentNodeId"), now_ms),
            "DOM.childNodeCountUpdated" => {
                self.mark_tree(node("nodeId"), now_ms);
                return node("nodeId").map(Self::push_children).into_iter().collect();
            }
            "DOM.attributeModified" | "DOM.attributeRemoved" | "DOM.characterDataModified" => {
                self.mark_node(node("nodeId"), now_ms)
            }
            // `el.style.x = ...` reports no attribute change, only this.
            "DOM.inlineStyleInvalidated" => {
                for id in p.get("nodeIds").and_then(|n| n.as_array()).into_iter().flatten() {
                    self.mark_node(id.as_u64(), now_ms);
                }
            }
            "DOM.shadowRootPushed" => {
                let cmds = p.get("root").map(|n| self.register_pushed(n)).unwrap_or_default();
                self.mark_tree(node("hostId"), now_ms);
                return cmds;
            }
            "DOM.shadowRootPopped" => self.mark_tree(node("hostId"), now_ms),
            "DOM.adoptedStyleSheetsModified" => {
                // The player only takes new constructed sheets in a keyframe.
                self.kf_due = true;
                self.mark_tree(node("nodeId"), now_ms);
            }
            "DOM.topLayerElementsUpdated" => {
                self.top_dirty = true;
                self.dirty.other = true;
                self.dirty.since.get_or_insert(now_ms);
            }
            "DOM.documentUpdated" => {
                self.need_get_document = true;
                self.trigger(now_ms)
            }
            // Pseudo elements and slot distribution are not recorded state.
            _ => {}
        }
        Vec::new()
    }

    /// The element showing out-of-process frame `frame` (its `#f` is serialized from the
    /// child document).
    fn frame_owner(&self, frame: &str) -> Option<u32> {
        let owner_in = |m: &Mirror, frame: &str| {
            m.nodes.iter().find_map(|(id, n)| match &n.kind {
                Kind::Element { frame_id: Some(f), .. } if f == frame => Some(*id),
                _ => None,
            })
        };
        // A frame nested in another out-of-process frame is owned by an element of that frame's
        // document: its page-level owner is that frame's owner (and so on up).
        let mut frame = frame.to_string();
        for _ in 0..16 {
            if let Some(id) = owner_in(&self.mirror, &frame) {
                return Some(id);
            }
            frame = self.child_frames.iter().find(|(_, m)| owner_in(m, &frame).is_some())?.0.clone();
        }
        None
    }

    /// Re-serializes (without reading) whatever shows sheet `owner`'s text.
    fn reserialize_owner(&mut self, owner: Option<u32>, now_ms: u64) {
        let Some(owner) = owner else { return };
        let unit = if self.mirror.nodes.contains_key(&owner) {
            Some(owner)
        } else {
            self.child_frames
                .iter()
                .find(|(_, m)| m.nodes.contains_key(&owner))
                .map(|(f, _)| f.clone())
                .and_then(|f| self.frame_owner(&f))
        };
        if let Some(u) = unit {
            self.dirty.reserialize.insert(u);
            self.dirty.since.get_or_insert(now_ms);
        }
    }

    fn vp(&self) -> Viewport {
        if !self.opts.emulate
            && let Some(vp) = &self.measured_vp
        {
            return vp.clone();
        }
        Viewport {
            w: self.opts.viewport_w,
            h: self.opts.viewport_h,
            dpr: self.opts.dpr,
            extra: Default::default(),
        }
    }

    /// Packs the platform fonts the page's text is rendered with, read through `files` (the
    /// browser's own font files: only a host on the browser's machine has them).
    pub fn enable_platform_fonts(&mut self, files: Box<dyn FontFiles>) {
        self.fonts.files = Some(files);
    }

    /// Uses `capture` for pixel tiles (e.g. a WebCodecs encoder in the extension), replacing
    /// the built-in one.
    pub fn enable_tiles(&mut self, capture: TileCapture) {
        self.tiles = Some(capture);
    }

    /// Tile hook, 1/3: the pixel-only elements of the top document's newest state.
    fn tiles_retarget(&mut self, now_ms: u64) {
        if self.tiles.is_none() {
            return;
        }
        let Viewport { dpr, w: vp_w, .. } = self.vp();
        let m = &self.mirror;
        let target = |id, video| Some(Target { id, backend: self.page_backend(id)?, video });
        let mut targets: Vec<Target> = m.elements_by_tag("canvas").into_iter().filter_map(|id| target(id, false)).collect();
        // The same rule as `opaque`: a video is pixels unless it plays a fetchable (packed) source.
        // Live, every video is pixels: a viewer sees the page's picture now, as a real-time
        // track, never after its whole file has crossed the link (and its sound is the page's).
        let live = self.live();
        targets.extend(
            m.elements_by_tag("video")
                .into_iter()
                .filter(|&id| live || !self.media_source(id).is_some_and(|s| is_http(&s)))
                .filter_map(|id| target(id, true)),
        );
        let Some(tc) = self.tiles.as_mut() else { return };
        let cmds = tc.set_targets(&targets, self.iso_ctx, dpr, f64::from(vp_w), now_ms);
        let cmds = self.tile_commands(cmds);
        self.tile_cmds.extend(cmds);
    }

    /// Tile hook, 2/3: the capture's commands as engine commands.
    fn tile_commands(&self, cmds: Vec<TileCmd>) -> Vec<CdpCommand> {
        cmds.into_iter().map(|c| CdpCommand::new(c.method, c.params, Followup::Tile(c.followup))).collect()
    }

    /// Tile hook, 3/3: finished tile frames become assets + `tile` events.
    fn drain_tiles(&mut self) {
        let Some(frames) = self.tiles.as_mut().map(|tc| tc.take_frames()) else { return };
        for f in frames {
            let a = (!f.drm).then(|| {
                let key = format!("tile:{}", hex::encode(&Sha256::digest(&f.bytes)[..8]));
                self.emit_asset(key.clone(), TILE_MIME, f.bytes);
                key
            });
            let epoch = self.epoch;
            let snd = self.sounding.contains(&f.id);
            self.emit_media(
                f.now_ms,
                EventPayload::Tile(TileEvent {
                    epoch,
                    id: f.id,
                    w: f.w,
                    h: f.h,
                    css_box: f.key.then_some([f.css.0, f.css.1]),
                    a,
                    key: f.key,
                    codec: f.codec,
                    drm: f.drm,
                    snd,
                    extra: Default::default(),
                }),
            );
        }
    }

    /// Media events (tile frames, sound) are their own track, ordered by capture time: they go
    /// to the sink at once, stamped with when their pixels or sound were captured, never held
    /// behind a state read (and never pushed later by one). The two tracks are each in time
    /// order; a file merges them (`domcast_format::sort_events`), a stream sends each as it
    /// comes. Before the first keyframe there is no timeline yet: nothing is emitted.
    fn emit_media(&mut self, capture_ms: u64, payload: EventPayload) {
        let Some(origin) = self.origin_t else { return };
        let t = capture_ms.saturating_sub(origin).max(self.last_media_t).max(self.page_t);
        self.last_media_t = t;
        self.sink.on_event(DcastEvent::new(t, payload));
    }

    /// The browser's sound output from `start_ms` (host clock), `d_ms` long, as Opus packets of
    /// `f_ms` each (`packets`: each prefixed with its u16 LE length), captured by the host (the
    /// engine has no audio). Becomes an asset and an `aud` event on the shared timeline.
    pub fn audio(&mut self, start_ms: u64, packets: Vec<u8>, sr: u32, ch: u32, d_ms: u32, f_ms: u32) {
        if packets.is_empty() || self.mirror.root.is_none() {
            return;
        }
        let key = format!("aud:{}", hex::encode(&Sha256::digest(&packets)[..8]));
        self.emit_asset(key.clone(), AUD_MIME, packets);
        self.emit_media(start_ms, EventPayload::Aud(AudEvent { a: key, codec: "opus".into(), sr, ch, d: d_ms, f: f_ms, extra: Default::default() }));
    }

    /// Host CPU time spent on tiles (decode, crop, encode), in microseconds.
    pub fn tile_cpu_us(&self) -> u64 {
        self.tiles.as_ref().map(|t| t.cpu_us).unwrap_or(0)
    }

    /// Pixel-only elements of the current state (page and child frames): canvases, and videos
    /// whose source is not a fetchable URL (blob:/MSE or none).
    fn opaque_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = std::iter::once(&self.mirror)
            .chain(self.child_frames.values())
            .flat_map(|m| {
                let mut v = m.elements_by_tag("canvas");
                v.extend(m.elements_by_tag("video").into_iter().filter(|id| self.live() || !self.media_source(*id).is_some_and(|s| is_http(&s))));
                v
            })
            .collect();
        ids.sort_unstable();
        ids
    }

    /// Serializes the current state's document.
    fn serialize_root(&mut self) -> Option<DomNode> {
        let root = self.mirror.root?;
        let ctx = Ctx {
            sheets: &self.sheets,
            sheet_by_owner: &self.sheet_by_owner,
            current_src: &self.values.current_src,
            undefined_tags: &self.undefined_tags,
            children: &self.child_frames,
            vp: self.vp(),
        };
        self.mirror.serialize(root, &ctx, &mut self.ids, None)
    }

    /// The platform font rules of the frames in the current state, by `#f` node.
    fn frame_fonts(&mut self) -> BTreeMap<u32, String> {
        let mut out = BTreeMap::new();
        for ((frame, backend), css) in self.fonts.frames() {
            let Some(doc) = self.ids.get(frame, *backend) else { continue };
            // An out-of-process frame's own document is its `<iframe>`'s in the target around it.
            let mirror = if frame == MAIN { Some(&self.mirror) } else { self.child_frames.get(frame) };
            let owner = match mirror {
                Some(m) if m.root == Some(doc) => std::iter::once(&self.mirror).chain(self.child_frames.values()).find_map(|m| m.frame_element(frame)),
                Some(m) => m.node(doc).and_then(|n| n.parent),
                None => None,
            };
            if let Some(owner) = owner {
                out.insert(Mirror::frame_node(owner, &mut self.ids), css.clone());
            }
        }
        out
    }

    /// The document (as [`FontState`] names it) node `id` is in.
    fn document_of(&self, id: u32) -> Option<DocKey> {
        let (frame, _) = self.ids.backend(id)?;
        let mirror = if frame == MAIN { &self.mirror } else { self.child_frames.get(frame)? };
        let mut at = id;
        while !matches!(mirror.node(at)?.kind, Kind::Document { .. }) {
            at = mirror.node(at)?.parent?;
        }
        self.ids.backend(at).map(|(f, b)| (f.to_string(), b))
    }

    /// The web fonts of each document: what the `@font-face` rules of its sheets define. A sheet
    /// whose document is not known (a constructed one) counts for all.
    fn update_webfonts(&mut self) {
        let mut all: HashSet<String> = HashSet::new();
        let mut of: HashMap<DocKey, HashSet<String>> = HashMap::new();
        for s in self.sheets.values() {
            let names = s.text.as_deref().map(font_face_families).unwrap_or_default();
            if names.is_empty() {
                continue;
            }
            match s.owner.and_then(|o| self.document_of(o)) {
                Some(doc) => of.entry(doc).or_default().extend(names),
                None => all.extend(names),
            }
        }
        for doc in self.fonts.docs() {
            let names = of.remove(&doc).unwrap_or_default().into_iter().chain(all.iter().cloned()).collect();
            self.fonts.set_webfonts(&doc, names);
        }
    }

    /// The full frame for the current state (keyframes and the final self-check).
    fn current_frame(&mut self) -> Option<FrameSnapshot> {
        let mut tree = self.serialize_root()?;
        set_frame_fonts(&mut tree, &self.frame_fonts());
        let root = self.mirror.root?;
        let mut adopted: Vec<String> = self.mirror.adopted.values().flatten().cloned().collect();
        adopted.sort();
        adopted.dedup();
        let mut sheets: Vec<StyleSheetRecord> = adopted
            .iter()
            .filter_map(|sid| self.sheets.get(sid))
            .map(|s| StyleSheetRecord {
                id: s.num,
                css: s.text.clone().unwrap_or_default(),
                media: None,
                disabled: s.disabled.then_some(true),
                adopted: Some(true),
                extra: Default::default(),
            })
            .collect();
        sheets.sort_by_key(|s| s.id);
        let adopted_sheets = self
            .mirror
            .adopted_of(root)
            .iter()
            .filter_map(|s| self.sheets.get(s))
            .map(|s| s.num)
            .collect();
        Some(FrameSnapshot {
            sizes: self.values.sizes.iter().map(|(id, (w, h))| (*id, *w, *h)).collect(),
            anims: self
                .anims
                .iter()
                .filter(|((id, _), _)| self.mirror.nodes.contains_key(id))
                .map(|((id, n), (t, r))| (*id, n.clone(), *t, *r))
                .collect(),
            trans: self
                .trans
                .values()
                .filter(|tr| self.mirror.nodes.contains_key(&tr.id) && tr.t + tr.delay + tr.d > self.last_t as f64)
                .cloned()
                .collect(),
            vstyle: self.vstyle.iter().filter(|(id, _)| self.mirror.nodes.contains_key(id)).map(|(id, c)| (*id, c.clone())).collect(),
            // A re-read gives the URL the document was loaded with; a pushState since is the URL.
            url: self.same_doc_url.clone().unwrap_or_else(|| self.mirror.document_url()),
            title: self.mirror.title(),
            vp: self.vp(),
            color_scheme: Some(self.opts.color_scheme),
            scroll: [self.win_scroll.0, self.win_scroll.1],
            sheets,
            adopted_sheets,
            tree,
            inputs: self.values.inputs.values().cloned().collect(),
            top_layer: self.top_layer.clone(),
            scrollbar: self.scrollbar_w,
            // A browser launched with `--hide-scrollbars` draws no scrollbars at all, whatever
            // the page's scrollbar styles (a `scrollbar-gutter: stable` it still keeps at the
            // classic width); otherwise the measured gutter tells.
            scrollbars: if self.opts.hidden_scrollbars {
                Some(Scrollbars::Kind(ScrollbarKind::Hidden))
            } else {
                self.scrollbar_w.map(|w| if w == 0 { Scrollbars::Kind(ScrollbarKind::Overlay) } else { Scrollbars::Gutter { gutter: w } })
            },
            opaque: self.opaque_ids(),
            fonts: self.fonts.css().cloned(),
            webfonts: self.webfonts.clone(),
            extra: Default::default(),
        })
    }

    /// Consumes one page CDP event; returns follow-up commands to send. DOM/CSS events only
    /// trigger a state read; nothing is reconstructed from them.
    pub fn handle_event(&mut self, method: &str, p: &Value, now_ms: u64) -> Vec<CdpCommand> {
        self.handle_event_from(None, method, p, now_ms)
    }

    /// Like [`Self::handle_event`] for an event from the page (`session: None`) or from an
    /// auto-attached child session (out-of-process iframe).
    pub fn handle_event_from(&mut self, session: Option<&str>, method: &str, p: &Value, now_ms: u64) -> Vec<CdpCommand> {
        if let Some(s) = session {
            return self.handle_child_event(s, method, p, now_ms);
        }
        match method {
            "Target.attachedToTarget" => self.on_attached(p, now_ms),
            "Target.detachedFromTarget" => self.on_detached(p, now_ms),
            "Page.screencastFrame" => match self.tiles.as_mut() {
                Some(tc) => {
                    let cmds = tc.on_frame(p, now_ms);
                    self.tile_commands(cmds)
                }
                None => Vec::new(),
            },
            RESYNC_EVENT => {
                // Events were lost: re-read every state class, and re-establish node ids.
                self.need_get_document = true;
                self.top_dirty = true;
                self.sheets_dirty.extend(self.sheets.keys().cloned());
                self.trigger(now_ms);
                Vec::new()
            }
            m if m.starts_with("DOM.") => self.on_dom_event(m, p, now_ms),
            "Animation.animationStarted" | "Animation.animationUpdated" => self.on_animation(p.get("animation").unwrap_or(&Value::Null), now_ms),
            "Animation.animationCanceled" => {
                if let Some(key) = p.get("id").and_then(|i| i.as_str()).and_then(|i| self.anim_keys.remove(i)) {
                    self.anims.remove(&key);
                    self.dirty.other = true;
                    self.dirty.since.get_or_insert(now_ms);
                }
                Vec::new()
            }
            "CSS.styleSheetAdded" => {
                let h = p.get("header").cloned().unwrap_or(Value::Null);
                if h.get("origin").and_then(|o| o.as_str()) != Some("regular") {
                    return Vec::new();
                }
                let sid = str_at(&h, "/styleSheetId");
                let owner = h.get("ownerNode").and_then(|o| o.as_u64()).map(|o| (MAIN.to_string(), o));
                let constructed = h.get("isConstructed").and_then(|b| b.as_bool()).unwrap_or(false);
                let disabled = h.get("disabled").and_then(|b| b.as_bool()).unwrap_or(false);
                self.ensure_sheet(&sid, owner, constructed, &str_at(&h, "/sourceURL"), disabled);
                self.read_sheet(&sid)
            }
            "CSS.styleSheetChanged" => {
                let sid = str_at(p, "/styleSheetId");
                if let Some(s) = self.sheets.get_mut(&sid) {
                    s.mutated = true;
                }
                // Only marked: the tick re-reads it. The event loop never waits on a read (a page
                // editing rules every few ms would put it behind the wire, and with it every
                // state read ordered after those events).
                if self.sheets.contains_key(&sid) {
                    self.sheets_dirty.insert(sid);
                }
                Vec::new()
            }
            // A web font loaded, or the faces changed: a read says which are loaded (Chrome does
            // not announce every one, e.g. a preloaded file's).
            "CSS.fontsUpdated" => {
                self.dirty.other = true;
                self.dirty.since.get_or_insert(now_ms);
                Vec::new()
            }
            "CSS.styleSheetRemoved" => {
                let sid = str_at(p, "/styleSheetId");
                if let Some(sheet) = self.sheets.remove(&sid)
                    && let Some(b) = sheet.owner
                    && self.sheet_by_owner.get(&b) == Some(&sid)
                {
                    self.sheet_by_owner.remove(&b);
                    self.reserialize_owner(Some(b), now_ms);
                }
                Vec::new()
            }
            "Runtime.executionContextCreated" => {
                let ctx = p.get("context").cloned().unwrap_or(Value::Null);
                let frame = str_at(&ctx, "/auxData/frameId");
                if str_at(&ctx, "/name") == ISOLATED_WORLD
                    && self.top_frame_id.as_deref().is_none_or(|top| top == frame)
                {
                    self.iso_ctx = ctx.get("id").and_then(|i| i.as_i64());
                    self.value_objs.clear();
                }
                Vec::new()
            }
            "Runtime.executionContextsCleared" => {
                self.iso_ctx = None;
                Vec::new()
            }
            "Runtime.executionContextDestroyed" => {
                if p.get("executionContextId").and_then(|i| i.as_i64()) == self.iso_ctx {
                    self.iso_ctx = None;
                }
                Vec::new()
            }
            "Runtime.bindingCalled" => {
                if str_at(p, "/name") != INTERACTION_BINDING {
                    return Vec::new();
                }
                let payload: Value = serde_json::from_str(&str_at(p, "/payload")).unwrap_or(Value::Null);
                self.on_interaction(&payload, now_ms)
            }
            "Runtime.consoleAPICalled" if self.opts.trace => {
                let lvl = match str_at(p, "/type").as_str() {
                    "warning" => LogLevel::Warn,
                    "error" | "assert" => LogLevel::Error,
                    "info" => LogLevel::Info,
                    _ => LogLevel::Log,
                };
                let text = p
                    .get("args")
                    .and_then(|a| a.as_array())
                    .into_iter()
                    .flatten()
                    .map(|a| match a.get("value") {
                        Some(Value::String(s)) => s.clone(),
                        Some(v) if !v.is_null() => v.to_string(),
                        _ => str_at(a, "/description"),
                    })
                    .collect::<Vec<_>>()
                    .join(" ");
                let t = self.stamp(now_ms);
                self.push(t, EventPayload::Log(LogEvent { lvl, text, extra: Default::default() }));
                Vec::new()
            }
            "Runtime.exceptionThrown" if self.opts.trace => {
                let d = p.get("exceptionDetails").cloned().unwrap_or(Value::Null);
                let mut text = str_at(&d, "/exception/description");
                if text.is_empty() {
                    text = str_at(&d, "/text");
                }
                let t = self.stamp(now_ms);
                self.push(t, EventPayload::Log(LogEvent { lvl: LogLevel::Error, text, extra: Default::default() }));
                Vec::new()
            }
            "Network.requestWillBeSent" => {
                self.note_redirect(String::new(), p);
                self.requested.insert(format!("|{}", str_at(p, "/requestId")));
                if self.opts.trace {
                    self.net.insert(
                        str_at(p, "/requestId"),
                        NetPending {
                            method: str_at(p, "/request/method"),
                            url: str_at(p, "/request/url"),
                            start: p.get("timestamp").and_then(|t| t.as_f64()).unwrap_or(0.0),
                            status: 0,
                        },
                    );
                }
                Vec::new()
            }
            "Network.responseReceived" => {
                let req_id = str_at(p, "/requestId");
                let url = str_at(p, "/response/url");
                if let Some(n) = self.net.get_mut(&req_id) {
                    n.status = p.pointer("/response/status").and_then(|s| s.as_u64()).unwrap_or(0) as u16;
                }
                self.note_status(&url, p);
                if !req_id.is_empty() && is_http(&url) && is_success(p) {
                    let mime = p.pointer("/response/mimeType").and_then(|v| v.as_str()).map(|s| s.to_string());
                    self.pending_requests.insert(req_id, (url, mime, str_at(p, "/type")));
                }
                Vec::new()
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                let req_id = str_at(p, "/requestId");
                self.note_finished(None, &req_id, method);
                if let Some(n) = self.net.remove(&req_id) {
                    let end = p.get("timestamp").and_then(|t| t.as_f64()).unwrap_or(n.start);
                    let res_bytes = p.get("encodedDataLength").and_then(|b| b.as_f64()).map(|b| b as u64);
                    let t = self.stamp(now_ms);
                    self.push(
                        t,
                        EventPayload::Net(NetEvent {
                            method: n.method,
                            url: n.url,
                            status: n.status,
                            dur_ms: ((end - n.start).max(0.0) * 1000.0) as u64,
                            req_bytes: None,
                            res_bytes,
                            req_body: None,
                            res_body: None,
                            extra: Default::default(),
                        }),
                    );
                }
                let also = self.redirected_from.remove(&req_id).unwrap_or_default();
                match self.pending_requests.remove(&req_id) {
                    Some((url, mime, res_type))
                        if method == "Network.loadingFinished" && !is_non_asset_type(&res_type) =>
                    {
                        vec![CdpCommand::new(
                            "Network.getResponseBody",
                            json!({ "requestId": req_id }),
                            Followup::ResponseBody { url, also, mime, res_type },
                        )]
                    }
                    _ => Vec::new(),
                }
            }
            "Page.frameNavigated" => {
                if p.pointer("/frame/parentId").is_none() {
                    self.need_get_document = true;
                    self.doc_gen += 1;
                    self.webfonts.clear();
                    self.held_kf = None;
                    super::trace(|| json!({ "ev": "commit", "gen": self.doc_gen, "url": str_at(p, "/frame/url") }));
                    self.value_objs.clear();
                    self.top_frame_id = Some(str_at(p, "/frame/id"));
                    self.nav_url = str_at(p, "/frame/url");
                    self.same_doc_url = None;
                    // The browser's own error page stands in for a document that failed to load.
                    let unreachable = str_at(p, "/frame/unreachableUrl");
                    if !unreachable.is_empty() || self.nav_url.starts_with("chrome-error://") {
                        let what = if unreachable.is_empty() { self.nav_url.clone() } else { unreachable };
                        self.nav_error.get_or_insert(format!("{what} (the browser shows its error page)"));
                    }
                    // A document restored from the back/forward cache is the painted document it
                    // was: no paint event comes for it.
                    self.painted = str_at(p, "/type") == "BackForwardCacheRestore";
                    if self.painted {
                        // Nor any network event: it may have loaded before we attached.
                        self.sweep.insert(None);
                    }
                    self.top_loader = str_at(p, "/frame/loaderId");
                    self.trigger(now_ms);
                } else if let Some(owner) = self.frame_owner(&str_at(p, "/frame/id")) {
                    // A child frame's commit changes only what its owner shows: read that
                    // subtree, not the whole page. An owner not read yet is read with the
                    // insertion that brought it.
                    self.dirty.trees.insert(owner);
                    self.dirty.since.get_or_insert(now_ms);
                }
                Vec::new()
            }
            "Page.frameStartedLoading" => {
                self.loading_frames.insert(str_at(p, "/frameId"));
                Vec::new()
            }
            "Page.frameStoppedLoading" => {
                let frame = str_at(p, "/frameId");
                self.loading_frames.remove(&frame);
                // Loaded without a paint (an empty document, a failed load): show what is there.
                if self.top_frame_id.as_deref() == Some(frame.as_str()) {
                    self.on_painted();
                }
                Vec::new()
            }
            "Page.lifecycleEvent" => {
                let name = str_at(p, "/name");
                if (name == "firstPaint" || name == "firstContentfulPaint")
                    && self.top_frame_id.as_deref() == Some(str_at(p, "/frameId").as_str())
                    && (self.top_loader.is_empty() || self.top_loader == str_at(p, "/loaderId"))
                {
                    self.on_painted();
                }
                Vec::new()
            }
            "Page.navigatedWithinDocument" => {
                if self.top_frame_id.as_deref() == Some(str_at(p, "/frameId").as_str()) && self.shown.is_some() {
                    let url = str_at(p, "/url");
                    self.nav_url = url.clone();
                    self.same_doc_url = Some(url.clone());
                    let t = self.stamp(now_ms);
                    let title = self.mirror.title();
                    let epoch = self.epoch;
                    self.push(t, EventPayload::Nav(NavEvent { epoch, url, title, kind: NavKind::Spa, extra: Default::default() }));
                }
                // The DOM changes of a same-document navigation arrive as DOM events.
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn ensure_sheet(&mut self, sid: &str, owner_key: Option<(String, u64)>, constructed: bool, source_url: &str, disabled: bool) {
        if sid.is_empty() {
            return;
        }
        let owner = owner_key.as_ref().and_then(|(f, b)| self.ids.get(f, *b));
        match self.sheets.get_mut(sid) {
            None => {
                let num = self.next_sheet_num;
                self.next_sheet_num += 1;
                self.sheets.insert(
                    sid.to_string(),
                    Sheet {
                        num,
                        owner_key,
                        owner,
                        constructed,
                        source_url: source_url.to_string(),
                        disabled,
                        text: None,
                        mutated: false,
                        session: None,
                    },
                );
            }
            Some(s) => {
                if owner_key.is_some() {
                    s.owner_key = owner_key;
                    s.owner = owner;
                }
                if !source_url.is_empty() {
                    s.source_url = source_url.to_string();
                }
                s.disabled = disabled;
            }
        }
        if let Some(b) = owner {
            self.sheet_by_owner.insert(b, sid.to_string());
        }
    }

    /// Node a sheet belongs to: its owner element, or a document/shadow root adopting it.
    fn sheet_node(&self, sid: &str) -> Option<(u32, Option<usize>)> {
        let sheet = self.sheets.get(sid)?;
        if let Some(owner) = sheet.owner {
            return Some((owner, None));
        }
        std::iter::once(&self.mirror)
            .chain(self.child_frames.values())
            .flat_map(|m| m.adopted.iter())
            .find_map(|(node, ids)| ids.iter().position(|s| s == sid).map(|i| (*node, Some(i))))
    }

    fn resolve_sheet_node(&self, sid: &str, verify: Option<String>) -> Option<CdpCommand> {
        // An owned sheet is read through its owner as the browser named it: a sheet reported
        // before the structure read that gives its owner a `.dcast` id is still verified.
        let (session, raw, index) = match self.sheets.get(sid)?.owner_key.as_ref() {
            Some((frame, raw)) if frame == MAIN => (None, *raw, None),
            Some((frame, raw)) => (Some(self.child_sessions.iter().find(|(_, f)| *f == frame).map(|(s, _)| s.clone())?), *raw, None),
            None => {
                let (node, index) = self.sheet_node(sid)?;
                let (session, raw) = self.raw_target(node)?;
                (session, raw, index)
            }
        };
        let mut params = json!({ "backendNodeId": raw, "objectGroup": OBJECT_GROUP });
        if session.is_none()
            && let Some(ctx) = self.iso_ctx
        {
            params["executionContextId"] = json!(ctx);
        }
        Some(
            CdpCommand::new(
                "DOM.resolveNode",
                params,
                Followup::SheetObject { sheet: sid.to_string(), index, verify },
            )
            .on(session.as_deref()),
        )
    }

    /// Session (`None` = the page) and `backendNodeId` of a `.dcast` node id.
    fn raw_target(&self, id: u32) -> Option<(Option<String>, u64)> {
        let (frame, raw) = self.ids.backend(id)?;
        if frame == MAIN {
            return Some((None, raw));
        }
        let session = self.child_sessions.iter().find(|(_, f)| *f == frame).map(|(s, _)| s.clone())?;
        Some((Some(session), raw))
    }

    /// The page's `backendNodeId` of a `.dcast` node id (`None` for nodes of child targets).
    fn page_backend(&self, id: u32) -> Option<u64> {
        self.ids.backend(id).filter(|(f, _)| *f == MAIN).map(|(_, b)| b)
    }

    fn defer(&mut self, backend: u64, msg: DeferredMsg) {
        if self.deferred.len() >= DEFER_MAX {
            self.deferred.remove(0);
        }
        self.deferred.push(Deferred { backend, reads: DEFER_READS, msg });
    }

    /// A structure read handed out ids: sheets bind to their owners, and the reports that waited
    /// for these nodes are handled now (in their order; their events keep their own times).
    fn ids_assigned(&mut self) -> Vec<CdpCommand> {
        for (sid, s) in self.sheets.iter_mut() {
            if s.owner.is_none()
                && let Some((f, b)) = &s.owner_key
                && let Some(id) = self.ids.get(f, *b)
            {
                s.owner = Some(id);
                self.sheet_by_owner.insert(id, sid.clone());
            }
        }
        let mut cmds = Vec::new();
        for mut d in std::mem::take(&mut self.deferred) {
            if self.ids.get(MAIN, d.backend).is_none() {
                d.reads -= 1;
                if d.reads > 0 {
                    self.deferred.push(d);
                }
                continue;
            }
            cmds.extend(match d.msg {
                DeferredMsg::Animation(a, now_ms) => self.on_animation(&a, now_ms),
                DeferredMsg::Response(f, r, now_ms) => self.handle_response(f, Ok(&r), now_ms),
            });
        }
        cmds
    }

    /// Session (`None` = the page) and `backendNodeId` of a `.dcast` node id, for hosts that
    /// address the node over CDP (tiles, live control). The map itself stays private.
    pub fn node_backend(&self, id: u32) -> Option<(Option<String>, u64)> {
        self.raw_target(id)
    }

    fn sheet_session(&self, sid: &str) -> Option<String> {
        self.sheets.get(sid).and_then(|s| s.session.clone())
    }

    /// Reads a sheet (coalesced per sheet). Source text is exact and preferred; the CSSOM is
    /// read only for sheets changed through it (see `VERIFY_SHEET_FN`).
    fn read_sheet(&mut self, sid: &str) -> Vec<CdpCommand> {
        let Some(sheet) = self.sheets.get(sid) else {
            return Vec::new();
        };
        if self.sheets_reading.contains(sid) {
            self.sheets_dirty.insert(sid.to_string());
            return Vec::new();
        }
        if sheet.constructed && self.sheet_node(sid).is_none() {
            // Not adopted anywhere (yet): nothing renders it; read when it is adopted.
            return Vec::new();
        }
        let cmd = if sheet.mutated {
            match self.resolve_sheet_node(sid, None) {
                Some(c) => c,
                None => self.sheet_source_cmd(sid),
            }
        } else {
            self.sheet_source_cmd(sid)
        };
        self.sheets_reading.insert(sid.to_string());
        vec![cmd]
    }

    /// Base URL for a sheet's relative URLs: its own URL, else the document's.
    fn sheet_base(&self, sid: &str) -> String {
        self.sheets
            .get(sid)
            .map(|s| s.source_url.clone())
            .filter(|u| is_http(u))
            .unwrap_or_else(|| self.mirror.document_url())
    }

    fn sheet_source_cmd(&self, sid: &str) -> CdpCommand {
        CdpCommand::new(
            "CSS.getStyleSheetText",
            json!({ "styleSheetId": sid }),
            Followup::SheetSource { sheet: sid.to_string() },
        )
        .on(self.sheet_session(sid).as_deref())
    }

    /// A sheet's source text arrived (`CSS.getStyleSheetText`).
    fn sheet_source(&mut self, sheet: String, result: Result<&Value, ()>, now_ms: u64) -> Vec<CdpCommand> {
        let Some(text) = result.ok().and_then(|r| r.get("text")).and_then(|t| t.as_str()).map(|t| t.to_string()) else {
            return match self.sheets.get(&sheet).is_some_and(|s| !s.mutated) {
                // No source (e.g. constructed via insertRule only): read the CSSOM.
                true => match self.resolve_sheet_node(&sheet, None) {
                    Some(c) => vec![c],
                    None => self.sheet_text_done(&sheet, None, now_ms),
                },
                false => self.sheet_text_done(&sheet, None, now_ms),
            };
        };
        if let Some(s) = self.sheets.get(&sheet)
            && s.owner_key.is_none()
            && !s.constructed
        {
            // `@import`ed sheet: inlined into its importer at pack time.
            if is_http(&s.source_url) {
                let url = s.source_url.clone();
                let css = absolutize_css_urls(&text, &url);
                self.emit_asset(url, "text/css", css.clone().into_bytes());
                return self.sheet_text_done(&sheet, Some(css), now_ms);
            }
            return self.sheet_text_done(&sheet, Some(text), now_ms);
        }
        match self.resolve_sheet_node(&sheet, Some(text.clone())) {
            Some(c) => vec![c],
            None => {
                let css = absolutize_css_urls(&text, &self.sheet_base(&sheet));
                self.sheet_text_done(&sheet, Some(css), now_ms)
            }
        }
    }

    fn sheet_text_done(&mut self, sid: &str, text: Option<String>, now_ms: u64) -> Vec<CdpCommand> {
        self.sheets_reading.remove(sid);
        let mut changed = false;
        if let (Some(text), Some(sheet)) = (text, self.sheets.get_mut(sid))
            && sheet.text.as_deref() != Some(text.as_str())
        {
            sheet.text = Some(text);
            changed = true;
        }
        if changed && let Some(sheet) = self.sheets.get(sid).cloned() {
            if sheet.constructed && self.shown.is_some() && self.mirror.adopted.values().flatten().any(|s| s == sid) {
                // Constructed sheets live outside the tree: replace their text in place.
                let t = self.stamp(now_ms);
                let epoch = self.epoch;
                self.push(
                    t,
                    EventPayload::Css(CssEvent {
                        epoch,
                        op: CssOp::Replace,
                        sheet_id: Some(sheet.num),
                        css: sheet.text.clone(),
                        idx: None,
                        rule: None,
                        owner_id: None,
                        sheet_ids: None,
                        extra: Default::default(),
                    }),
                );
            }
            // Owned sheets are part of the tree: the next diff carries the new text.
            self.reserialize_owner(sheet.owner, now_ms);
        }
        if self.awaiting_ready && !self.first_sheet_reads_pending() && self.painted {
            super::trace(|| json!({ "ev": "sheetsready", "gen": self.doc_gen, "held": self.held_kf.is_some() }));
            match self.held_kf.take().filter(|&(_, _, g)| g == self.doc_gen && g == self.accepting_gen) {
                // The held read is the document as painted, now with its sheets: its keyframe.
                Some((index, t, _)) => {
                    self.awaiting_ready = false;
                    self.sink.on_read_result(index, false);
                    self.emit_kf(KfReason::NewDocument, t);
                    self.flush_held();
                    self.sink.on_read_result(index, true);
                    // The keyframe's pixel elements start their capture now, as after a read.
                    return std::mem::take(&mut self.tile_cmds);
                }
                None => self.ready_kick = true,
            }
        }
        // Changed while it was read: the next tick reads it again. Not a follow-up here: a sheet
        // that changes continuously (an animation editing its rules) would otherwise chain reads
        // forever in front of whatever this command queue holds next (a state read, which then
        // never completes). (feat/stream-feel 19c3a53)
        Vec::new()
    }

    /// Reads sheets of the current state that were never read (e.g. adopted after creation).
    fn read_unread_sheets(&mut self) -> Vec<CdpCommand> {
        let adopted: Vec<String> = std::iter::once(&self.mirror)
            .chain(self.child_frames.values())
            .flat_map(|m| m.adopted.values().flatten().cloned())
            .collect();
        let mut cmds = Vec::new();
        for sid in adopted {
            self.ensure_sheet(&sid, None, true, "", false);
            if self.sheets.get(&sid).is_some_and(|s| s.text.is_none()) {
                cmds.extend(self.read_sheet(&sid));
            }
        }
        cmds
    }

    fn on_interaction(&mut self, v: &Value, now_ms: u64) -> Vec<CdpCommand> {
        let t = self.stamp(now_ms);
        let num = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let handle = |k: &str| v.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
        match v.get("k").and_then(|k| k.as_str()).unwrap_or("") {
            k @ ("m" | "d" | "u" | "c") => {
                let kind = match k {
                    "m" => PtrKind::Move,
                    "d" => PtrKind::Down,
                    "u" => PtrKind::Up,
                    _ => PtrKind::Click,
                };
                let (x, y) = (num("x"), num("y"));
                self.last_ptr = (x, y);
                self.ptr_seen = true;
                // One hit test at a time: a move made while one is in flight is recorded now and
                // its hover read when that one lands (never dropped, never on a timer).
                if kind == PtrKind::Move && self.hover_probe > 0 {
                    self.hover_stale = true;
                    let epoch = self.epoch;
                    self.push(
                        t,
                        EventPayload::Ptr(PtrEvent {
                            epoch,
                            k: kind,
                            x,
                            y,
                            id: None,
                            sel: None,
                            label: None,
                            hover: None,
                            focus: None,
                            tx: None,
                            ty: None,
                            loc: None,
                            fv: None,
                            extra: Default::default(),
                        }),
                    );
                    return Vec::new();
                }
                if kind != PtrKind::Move
                    && let h @ 1.. = handle("s")
                    && self.iso_ctx.is_some()
                {
                    // The event's own target, not whatever is under the coordinates now.
                    let kb = v.get("kb").and_then(|b| b.as_u64()) == Some(1);
                    return self.take(h, t, Purpose::Ptr { k: kind, x, y, kb });
                }
                self.hover_probe += 1;
                self.hover_stale = false;
                vec![self.hit_test(Followup::Pointer { t, k: kind, x, y })]
            }
            // Values come from the engine: the reported node's live values are read next.
            k @ ("s" | "i") => {
                if k == "s" {
                    self.scroll_t = Some(self.scroll_t.map_or(t, |s| s.max(t)));
                }
                match handle("s") {
                    0 => {
                        self.dirty.other = true;
                        self.dirty.since.get_or_insert(now_ms);
                        Vec::new()
                    }
                    h => self.take(h, t, Purpose::Values),
                }
            }
            "md" => {
                let k = match v.get("r").and_then(|r| r.as_str()).unwrap_or("") {
                    "play" => MediaKind::Play,
                    "pause" => MediaKind::Pause,
                    "seeked" => MediaKind::Seeked,
                    "ratechange" => MediaKind::Rate,
                    "volumechange" => MediaKind::Vol,
                    "ended" => MediaKind::Ended,
                    _ => return Vec::new(),
                };
                self.take(handle("s"), t, Purpose::Media { k })
            }
            "v" => {
                self.dirty.other = true;
                self.dirty.since.get_or_insert(now_ms);
                Vec::new()
            }
            "f" => match handle("s") {
                0 => {
                    self.focus = None;
                    self.focus_visible = None;
                    self.emit_focus(t);
                    Vec::new()
                }
                h => self.take(h, t, Purpose::Focus { fv: None }),
            },
            "sel" => self.take(
                handle("a"),
                t,
                Purpose::SelAnchor {
                    ao: num("ao") as usize,
                    fo: num("fo") as usize,
                    focus_handle: handle("f"),
                },
            ),
            _ => Vec::new(),
        }
    }

    fn take(&self, handle: u64, t: u64, purpose: Purpose) -> Vec<CdpCommand> {
        let Some(ctx) = self.iso_ctx else {
            return Vec::new();
        };
        if handle == 0 {
            return Vec::new();
        }
        vec![CdpCommand::new(
            "Runtime.evaluate",
            json!({
                "expression": format!("globalThis.__dcI ? globalThis.__dcI.take({handle}) : null"),
                "contextId": ctx,
                "objectGroup": OBJECT_GROUP,
            }),
            Followup::Take { t, purpose },
        )]
    }

    fn call_on(object_id: &str, function: &str, args: Vec<Value>, followup: Followup) -> CdpCommand {
        CdpCommand::new(
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "functionDeclaration": function,
                "arguments": args.into_iter().map(|a| json!({ "value": a })).collect::<Vec<_>>(),
                "returnByValue": true,
            }),
            followup,
        )
    }

    /// Maps engine time to timeline time (ms since the first keyframe).
    pub fn timeline_ms(&self, t: u64) -> u64 {
        t.saturating_sub(self.origin_t.unwrap_or(0))
    }

    /// Resizes the emulated viewport (e.g. a live viewer taking control). Returns the command
    /// to send; the next state read records the new size as a `vp` event.
    pub fn set_viewport(&mut self, w: u32, h: u32, now_ms: u64) -> CdpCommand {
        self.opts.emulate = true;
        self.opts.viewport_w = w;
        self.opts.viewport_h = h;
        self.trigger(now_ms);
        CdpCommand::new(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": w, "height": h, "deviceScaleFactor": self.opts.dpr, "mobile": false }),
            Followup::Ignore,
        )
    }

    /// Records a marker. With a selector, returns a command resolving it to a node id first.
    pub fn mark(
        &mut self,
        name: &str,
        label: Option<&str>,
        sel: Option<&str>,
        data: Option<Value>,
        now_ms: u64,
    ) -> (u64, Option<CdpCommand>) {
        let t = self.stamp(now_ms);
        // The engine's own selector match, on the document as the DOM agent knows it.
        let root = self.mirror.root.and_then(|r| self.page_backend(r));
        let doc = root.and_then(|r| self.node_ids.iter().find(|(_, b)| Some(**b) == Some(r)).map(|(n, _)| *n));
        if let (Some(sel), Some(doc)) = (sel, doc) {
            return (
                t,
                Some(CdpCommand::new(
                    "DOM.querySelector",
                    json!({ "nodeId": doc, "selector": sel }),
                    Followup::MarkQuery {
                        t,
                        mark: Purpose::Mark {
                            name: name.to_string(),
                            label: label.map(|s| s.to_string()),
                            sel: Some(sel.to_string()),
                            data,
                        },
                    },
                )),
            );
        }
        self.record_mark(t, name.to_string(), label.map(|s| s.to_string()), sel.map(|s| s.to_string()), None, data);
        (t, None)
    }

    fn mark_on(&mut self, t: u64, mark: Purpose, id: Option<u32>) -> Vec<CdpCommand> {
        if let Purpose::Mark { name, label, sel, data } = mark {
            self.record_mark(t, name, label, sel, id, data);
        }
        Vec::new()
    }

    fn record_mark(&mut self, t: u64, name: String, label: Option<String>, sel: Option<String>, id: Option<u32>, data: Option<Value>) {
        self.markers.push(MarkerEntry {
            t,
            name: name.clone(),
            label: label.clone(),
            target_id: id,
            data: data.clone(),
            extra: Default::default(),
        });
        self.push(t, EventPayload::Mark(MarkEvent { name, label, id, sel, data, extra: Default::default() }));
    }

    /// Page facts no CDP method reports: `w`, the reserved scrollbar gutter, and `fonts`, the web
    /// font families whose files are loaded, in the document and the frames of its origin.
    fn page_facts_cmd(&self, followup: Followup) -> CdpCommand {
        let mut sb = json!({ "expression": PAGE_FACTS_JS, "returnByValue": true });
        if let Some(ctx) = self.iso_ctx {
            sb["contextId"] = json!(ctx);
        }
        CdpCommand::new("Runtime.evaluate", sb, followup)
    }

    fn page_facts(&mut self, result: Result<&Value, ()>) {
        let Some(v) = result.ok().and_then(|r| r.pointer("/result/value")) else { return };
        if let Some(w) = v.get("w").and_then(|w| w.as_f64()) {
            self.scrollbar_w = Some(w.round() as u32);
        }
        if let Some(fonts) = v.get("fonts").and_then(|f| f.as_array()) {
            self.webfonts = fonts.iter().filter_map(|f| f.as_str().map(str::to_string)).collect();
        }
    }

    /// Font requests not seen yet in a snapshot of document `doc_gen` (of an out-of-process
    /// frame's `session`): asks which faces rendered them (the rules change once the answers are
    /// in).
    fn font_requests(&mut self, r: &Value, doc_gen: u64, session: Option<String>) -> Vec<CdpCommand> {
        let frame = match &session {
            None => MAIN.to_string(),
            Some(s) => match self.child_sessions.get(s) {
                Some(f) => f.clone(),
                None => return Vec::new(),
            },
        };
        let reqs = self.fonts.on_snapshot(r, doc_gen, &frame);
        if self.fonts.rebuild() {
            self.dirty.other = true;
        }
        if reqs.is_empty() {
            return Vec::new();
        }
        let (reqs, backends): (Vec<(DocKey, FontRequest)>, Vec<u64>) = reqs.into_iter().map(|(d, r, b)| ((d, r), b)).unzip();
        let on = session.clone();
        vec![CdpCommand::new("DOM.pushNodesByBackendIdsToFrontend", json!({ "backendNodeIds": backends }), Followup::FontNodes { doc_gen, session, reqs }).on(on.as_deref())]
    }

    /// Elements were added: their text may use a font request no read has seen, whose face a
    /// replay needs as soon as the text shows (not at the next full read). One font snapshot in
    /// flight, and at most a tenth of the time spent in them; additions meanwhile make one more
    /// due, which a tick starts once it is allowed.
    fn font_snapshot_cmd(&mut self, now_ms: u64) -> Option<CdpCommand> {
        self.fonts.files.as_ref()?;
        if self.fonts.snap_started.is_some() || now_ms < self.fonts.snap_next {
            self.fonts.snap_due = true;
            return None;
        }
        self.fonts.snap_due = false;
        self.fonts.snap_started = Some(now_ms);
        Some(CdpCommand::new(
            "DOMSnapshot.captureSnapshot",
            json!({ "computedStyles": SNAPSHOT_STYLES }),
            Followup::FontSnapshot { doc_gen: self.doc_gen },
        ))
    }

    /// One full state read: structure, values, metrics, structure again (consistency check).
    fn state_read_cmds(&self) -> Vec<CdpCommand> {
        let cmds = vec![
            self.page_facts_cmd(Followup::Scrollbar),
            CdpCommand::new("Page.getLayoutMetrics", json!({}), Followup::Metrics),
            CdpCommand::new(
                "DOMSnapshot.captureSnapshot",
                json!({ "computedStyles": SNAPSHOT_STYLES, "includeDOMRects": true }),
                Followup::Values,
            ),
            self.structure_cmd(),
        ];
        cmds.into_iter().map(CdpCommand::pipelined).collect()
    }

    /// The structure read of a full read. `DOM.getDocument` re-numbers every node, so in-flight
    /// events would reference ids the engine dropped (forcing more full reads, which re-number
    /// again). It is used only to establish a document (first read, new document, resync);
    /// later full reads describe the same document root, which reads the same state and keeps
    /// every node id stable.
    fn structure_cmd(&self) -> CdpCommand {
        match self.mirror.root.filter(|_| !self.need_get_document && !self.node_ids.is_empty()) {
            Some(root) => CdpCommand::new(
                "DOM.describeNode",
                json!({ "backendNodeId": self.page_backend(root), "depth": READ_DEPTH, "pierce": true }),
                Followup::StructureA,
            ),
            None => CdpCommand::new("DOM.getDocument", json!({ "depth": READ_DEPTH, "pierce": true }), Followup::StructureA),
        }
    }

    /// Is the shown state the current document's (so changes can be read as subtrees)?
    fn shown_current(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| Some(s.root) == self.mirror.root && s.doc_gen == self.doc_gen)
    }

    /// How long the oldest pending change waited for this read.
    fn account_lag(&mut self, now_ms: u64) {
        if let Some(since) = self.dirty.since
            && self.shown_current()
        {
            let lag = now_ms.saturating_sub(since);
            self.stats.max_lag_ms = self.stats.max_lag_ms.max(lag);
            if lag > LAG_BOUND_MS {
                self.stats.late_reads += 1;
            }
        }
    }

    /// A full read: the whole document, its values and every child frame.
    fn begin_read(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        self.account_lag(now_ms);
        // Nothing was pending: whatever this read finds that the event-driven reads did not
        // is drift.
        let heartbeat = self.dirty.is_empty();
        self.dirty = Dirty::default();
        self.ready_kick = false;
        self.read_scroll_t = self.scroll_t.take();
        self.building = None;
        self.stats.started += 1;
        super::trace(|| json!({ "ev": "frb", "i": self.stats.started, "gen": self.doc_gen, "shown": self.shown_current(), "painted": self.painted,
            "sheets": self.sheets_reading.iter().filter(|sid| self.sheets.get(*sid).is_some_and(|s| s.text.is_none())).count(), "awaiting": self.awaiting_ready }));
        self.read = Some(ReadInFlight {
            index: self.stats.started,
            doc_gen: self.doc_gen,
            started: now_ms,
            values: None,
            accepted: None,
            child_queue: Vec::new(),
            children: HashMap::new(),
            heartbeat,
        });
        let mut cmds = self.video_style_cmds();
        cmds.extend(self.state_read_cmds());
        cmds
    }

    /// The computed styles of every `<video>`, read from the engine with each state read: a
    /// style rule or a layout change elsewhere changes them without touching the element. First
    /// the DOM agent's ids of the `<head>` (the defaults) and the videos.
    fn video_style_cmds(&self) -> Vec<CdpCommand> {
        let videos = self.mirror.elements_by_tag("video");
        let Some(head) = self.mirror.elements_by_tag("head").into_iter().next().filter(|_| !videos.is_empty()) else {
            return Vec::new();
        };
        // The page's backend ids of the recorded nodes (the engine owns the id space).
        let (ids, backends): (Vec<u32>, Vec<u64>) = std::iter::once(head).chain(videos).filter_map(|id| Some((id, self.page_backend(id)?))).unzip();
        if ids.first() != Some(&head) {
            return Vec::new();
        }
        vec![CdpCommand::new("DOM.pushNodesByBackendIdsToFrontend", json!({ "backendNodeIds": backends }), Followup::VideoStyleNodes { ids }).pipelined()]
    }

    /// The value-bearing nodes of the state whose values no event reports: every form field
    /// and every scrolled element.
    fn value_set(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self
            .mirror
            .nodes
            .iter()
            .filter(|(_, n)| matches!(&n.kind, Kind::Element { tag, .. } if is_form_value(tag)))
            .map(|(id, _)| *id)
            .collect();
        ids.extend(self.values.el_scroll.keys().filter(|id| self.mirror.nodes.contains_key(id)));
        ids
    }

    /// A subtree read: only what DOM events and interactions marked dirty.
    fn begin_subtree(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        self.account_lag(now_ms);
        let d = std::mem::take(&mut self.dirty);
        self.begin_subtree_with(d, now_ms, false)
    }

    /// One heartbeat chunk: the next unit of the round-robin re-read (at most
    /// [`HEARTBEAT_CHUNK_NODES`] nodes), as an ordinary subtree read with its values. A cycle
    /// starts by re-reading sheets, the top layer and child frames.
    fn begin_heartbeat_chunk(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        // A cycle covers the document about once per HEARTBEAT_MS: chunks are spread over it
        // (each still bounded), not run back to back.
        if now_ms < self.hb_next {
            return Vec::new();
        }
        if self.hb_queue.is_empty() {
            self.hb_queue = self.heartbeat_units();
            self.hb_queue.reverse();
            self.hb_gap = HEARTBEAT_MS / (self.hb_queue.len().max(1) as u64);
            self.top_dirty = true;
            self.sheets_dirty.extend(self.sheets.keys().cloned());
            self.dirty.children.extend(self.child_sessions.keys().filter(|s| !self.unreadable.contains(*s)).cloned());
            if !self.dirty.children.is_empty() {
                self.dirty.since.get_or_insert(now_ms);
            }
        }
        let Some(unit) = std::iter::from_fn(|| self.hb_queue.pop()).find(|u| self.mirror.nodes.contains_key(u)) else {
            return Vec::new();
        };
        let mut values = BTreeSet::new();
        let mut stack = vec![unit];
        while let Some(id) = stack.pop() {
            if self.mirror.tag(id).is_some_and(is_value_bearing) {
                values.insert(id);
            }
            if let Some(n) = self.mirror.nodes.get(&id) {
                stack.extend(Mirror::kids_of_pub(n));
            }
        }
        self.hb_next = now_ms + self.hb_gap;
        let d = Dirty { trees: [unit].into_iter().collect(), values, ..Default::default() };
        self.begin_subtree_with(d, now_ms, true)
    }

    /// The heartbeat's units: subtrees of at most [`HEARTBEAT_CHUNK_NODES`] nodes covering the
    /// document (a larger element is split into its children; a same-process frame is one unit).
    fn heartbeat_units(&self) -> Vec<u32> {
        let Some(root) = self.mirror.root else { return Vec::new() };
        // Subtree sizes, post-order without recursion.
        let mut size: HashMap<u32, usize> = HashMap::new();
        let mut stack = vec![(root, false)];
        while let Some((id, done)) = stack.pop() {
            let Some(n) = self.mirror.nodes.get(&id) else { continue };
            let kids = Mirror::kids_of_pub(n);
            if done {
                let s = 1 + kids.iter().map(|k| size.get(k).copied().unwrap_or(0)).sum::<usize>();
                size.insert(id, s);
            } else {
                stack.push((id, true));
                stack.extend(kids.into_iter().map(|k| (k, false)));
            }
        }
        let mut units = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            let Some(n) = self.mirror.nodes.get(&id) else { continue };
            let frame = matches!(&n.kind, Kind::Element { content_doc: Some(_), .. });
            let element = matches!(&n.kind, Kind::Element { .. });
            if element && (frame || size.get(&id).copied().unwrap_or(0) <= HEARTBEAT_CHUNK_NODES) {
                units.push(id);
            } else {
                // Text, comments and a too-large element's own content are reported by events.
                let mut kids = Mirror::kids_of_pub(n);
                kids.reverse();
                stack.extend(kids);
            }
        }
        units
    }

    fn begin_subtree_with(&mut self, d: Dirty, now_ms: u64, heartbeat: bool) -> Vec<CdpCommand> {
        // Only a read of scroll state covers a reported scroll (an element's values are marked
        // once its node resolves, which may be a read later); a heartbeat chunk never does.
        self.read_scroll_t = if !heartbeat && (d.other || !d.values.is_empty()) { self.scroll_t.take() } else { None };
        self.building = None;
        let mut roots: Vec<u32> = d.trees.iter().filter_map(|id| self.mirror.diff_root(*id)).collect();
        roots.sort_unstable();
        roots.dedup();
        let all = roots.clone();
        roots.retain(|r| !all.iter().any(|o| o != r && self.mirror.is_within(*r, *o)));
        let content: Vec<u32> = d
            .nodes
            .iter()
            .copied()
            .filter(|id| self.mirror.diff_root(*id).is_some() && !roots.iter().any(|r| self.mirror.is_within(*id, *r)))
            .collect();
        let mut cmds: Vec<CdpCommand> = roots
            .iter()
            .map(|r| {
                CdpCommand::new(
                    "DOM.describeNode",
                    json!({ "backendNodeId": self.page_backend(*r), "depth": READ_DEPTH, "pierce": true }),
                    Followup::Subtree { root: *r },
                )
            })
            .collect();
        cmds.extend(content.iter().map(|id| {
            CdpCommand::new("DOM.describeNode", json!({ "backendNodeId": self.page_backend(*id), "depth": 0 }), Followup::NodeContent { id: *id })
        }));
        if self.top_dirty {
            self.top_dirty = false;
            cmds.push(CdpCommand::new("DOM.getTopLayerElements", json!({}), Followup::TopLayer));
        }
        let child_queue: Vec<String> =
            d.children.into_iter().filter(|s| self.child_sessions.contains_key(s) && !self.unreadable.contains(s)).collect();
        cmds.extend(self.children_read_cmds(&child_queue));
        cmds.extend(self.video_style_cmds());
        let boxes: Vec<u32> = self.values.sizes.keys().copied().filter(|id| self.mirror.nodes.contains_key(id)).collect();
        cmds.extend(boxes.into_iter().map(|id| CdpCommand::new("DOM.getBoxModel", json!({ "backendNodeId": self.page_backend(id) }), Followup::BoxSize { id })));
        cmds.push(CdpCommand::new("Page.getLayoutMetrics", json!({}), Followup::SubtreeStructureDone));
        let cmds: Vec<CdpCommand> = cmds.into_iter().map(CdpCommand::pipelined).collect();
        self.stats.started += 1;
        self.subtree = Some(SubtreeRead {
            index: self.stats.started,
            doc_gen: self.doc_gen,
            started: now_ms,
            roots,
            parts: Vec::new(),
            nodes: Vec::new(),
            content,
            values: d.values.into_iter().collect(),
            reserialize: d.reserialize,
            child_queue,
            children: HashMap::new(),
            heartbeat,
        });
        cmds
    }

    /// Subtree read, structure phase done: merge the re-read subtrees and child frames into
    /// the state, then read the live values of value-bearing nodes among them.
    fn subtree_structure_done(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        let Some(mut read) = self.subtree.take() else {
            return Vec::new();
        };
        if read.doc_gen != self.doc_gen {
            // Overtaken by a commit: nothing it read enters the state (the pending full read
            // shows the new document); it only ends.
            self.subtree = Some(read);
            return vec![self.page_facts_cmd(Followup::SubtreeDone)];
        }
        let mut removed = Vec::new();
        for (root, _) in &read.parts {
            if self.mirror.nodes.contains_key(root) {
                removed.extend(self.mirror.detach_descendants(*root));
            }
        }
        let mut value_nodes = std::mem::take(&mut read.values);
        let mut new_tags = BTreeSet::new();
        for (root, part) in std::mem::take(&mut read.parts) {
            if !self.mirror.nodes.contains_key(&root) {
                continue;
            }
            for (id, n) in &part.nodes {
                if let Kind::Element { tag, svg, .. } = &n.kind {
                    if is_value_bearing(tag) {
                        value_nodes.push(*id);
                    }
                    if !svg && tag.contains('-') && !self.known_tags.contains(tag) {
                        new_tags.insert(tag.to_ascii_lowercase());
                    }
                }
            }
            self.mirror.merge_subtree(root, part);
        }
        removed.retain(|id| !self.mirror.nodes.contains_key(id));
        for id in &removed {
            self.forget_values(*id);
        }
        for (id, v) in std::mem::take(&mut read.nodes) {
            self.mirror.update_node(id, &v);
            if self.mirror.tag(id).is_some_and(is_value_bearing) {
                value_nodes.push(id);
            }
        }
        for (frame, (m, v)) in std::mem::take(&mut read.children) {
            if let Some(old) = self.child_frames.remove(&frame) {
                for id in old.nodes.keys() {
                    self.forget_values(*id);
                }
            }
            if let Some(v) = v {
                let ids = &self.ids;
                let part = self.parse_values(&m, &v, &|b| ids.get(&frame, b));
                self.values.inputs.extend(part.inputs);
                self.values.current_src.extend(part.current_src);
                self.values.media_src.extend(part.media_src);
                self.values.el_scroll.extend(part.el_scroll);
            }
            self.child_frames.insert(frame.clone(), m);
            if let Some(owner) = self.frame_owner(&frame) {
                read.reserialize.insert(owner);
            }
        }
        let mut cmds = Vec::new();
        if !new_tags.is_empty() {
            let tags: Vec<String> = new_tags.into_iter().collect();
            cmds.push(Self::defined_cmd(&tags, Followup::DefinedTags { tags: tags.clone() }));
        }
        // Every form field and scroller the state knows is read with every read: values set by
        // script raise no event (REVIEW-V1 M6). Those with a handle are read in one command.
        value_nodes.extend(self.value_set());
        value_nodes.sort_unstable();
        value_nodes.dedup();
        value_nodes.retain(|id| self.mirror.nodes.contains_key(id));
        if let Some(ctx) = self.iso_ctx {
            let (known, rest): (Vec<u32>, Vec<u32>) = value_nodes.into_iter().partition(|id| self.value_objs.contains_key(id));
            value_nodes = rest;
            if !known.is_empty() {
                let args: Vec<Value> = known.iter().map(|id| json!({ "objectId": self.value_objs[id] })).collect();
                cmds.push(CdpCommand::new(
                    "Runtime.callFunctionOn",
                    json!({
                        "executionContextId": ctx,
                        "functionDeclaration": format!("function(...e){{const f={READ_VALUE_FN};return e.map(n=>{{try{{return f.call(n)}}catch(_){{return null}}}})}}"),
                        "arguments": args,
                        "returnByValue": true,
                    }),
                    Followup::ValueBatch { ids: known },
                ));
            }
            if value_nodes.len() > VALUE_READS_PER_READ {
                // The rest is read next time (and counted as waiting).
                self.dirty.values.extend(value_nodes.split_off(VALUE_READS_PER_READ));
                self.dirty.since.get_or_insert(read.started);
            }
            for id in &value_nodes {
                cmds.push(CdpCommand::new(
                    "DOM.resolveNode",
                    json!({ "backendNodeId": self.page_backend(*id), "executionContextId": ctx, "objectGroup": OBJECT_GROUP }),
                    Followup::ValueObject { id: *id },
                ));
            }
        }
        cmds.push(self.page_facts_cmd(Followup::SubtreeDone));
        let _ = now_ms;
        self.subtree = Some(read);
        cmds
    }

    /// Subtree read complete: emit the diff of the re-read subtrees, stamped at the read's start.
    /// Brackets a subtree read's events for the sink (`on_read_result`).
    fn finish_subtree(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        let Some(index) = self.subtree.as_ref().map(|r| r.index) else {
            return Vec::new();
        };
        self.sink.on_read_result(index, false);
        let cmds = self.finish_subtree_inner(now_ms);
        self.sink.on_read_result(index, true);
        cmds
    }

    fn finish_subtree_inner(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        let Some(read) = self.subtree.take() else {
            return Vec::new();
        };
        let cost = now_ms.saturating_sub(read.started);
        self.stats.reads += 1;
        self.stats.subtree_reads += 1;
        self.stats.subtree_ms += cost;
        self.stats.total_ms += cost;
        self.stats.max_ms = self.stats.max_ms.max(cost);
        self.stats.last_ms = cost;
        let t = read.started;
        if read.doc_gen != self.doc_gen {
            // An event belongs to the document it came from: what this read saw belongs to the
            // new one, whose keyframe (the full read the commit asked for) shows it.
            self.flush_held_until(t);
            return Vec::new();
        }
        // Held events up to the read's start go first, or up to a reported scroll it reads,
        // whose offsets are stamped at the report.
        self.flush_held_until(t.min(self.read_scroll_t.unwrap_or(u64::MAX)));
        self.last_t = self.last_t.max(t);
        // Units serialized and diffed as a whole; other changed nodes are diffed alone.
        let mut units: Vec<u32> = read.roots.clone();
        let mut alone = Vec::new();
        for id in read.content {
            let Some(n) = self.mirror.nodes.get(&id) else { continue };
            let parent = n.parent;
            let whole = match &n.kind {
                // `<style>` text is shown through the owner's sheet text: re-serialize the owner.
                Kind::Text(_) | Kind::Comment(_) => parent.filter(|p| self.mirror.is_css_owner(*p)),
                // An element becoming / leaving a style owner changes its serialized tag.
                Kind::Element { .. } => {
                    let shown_style = self.shown.as_ref().and_then(|s| find(&s.tree, id)).is_some_and(
                        |d| matches!(d, DomNode::Element { tag, .. } if tag == "style"),
                    );
                    (self.mirror.is_css_owner(id) || shown_style)
                        .then(|| parent.and_then(|p| self.mirror.diff_root(p)))
                        .flatten()
                }
                _ => None,
            };
            match whole {
                Some(u) => units.push(u),
                None => alone.push(id),
            }
        }
        units.extend(read.reserialize.iter().filter_map(|id| self.mirror.diff_root(*id)));
        units.sort_unstable();
        units.dedup();
        let all = units.clone();
        units.retain(|u| !all.iter().any(|o| o != u && self.mirror.is_within(*u, *o)));
        alone.retain(|id| !units.iter().any(|u| self.mirror.is_within(*id, *u)));
        if self.kf_due
            || t >= self.last_kf_t + self.opts.keyframe_interval_ms.max(500)
            || self.muts_since_kf >= 500
        {
            // Whatever the read added is in the keyframe.
            self.elements_added |= !read.roots.is_empty();
            self.emit_kf(KfReason::Refresh, t);
        } else {
            self.emit_subtree_diff(&units, &alone, t, read.heartbeat && !self.dirty.full);
        }
        self.flush_held();
        let mut cmds = self.read_unread_sheets();
        if std::mem::take(&mut self.elements_added) {
            cmds.extend(self.font_snapshot_cmd(now_ms));
        }
        if self.top_dirty {
            self.top_dirty = false;
            cmds.push(CdpCommand::new("DOM.getTopLayerElements", json!({}), Followup::TopLayer));
        }
        // A keyframe here retargeted the pixel elements: their capture starts now.
        cmds.append(&mut self.tile_cmds);
        cmds
    }

    /// Media elements whose playback is recorded as `media` state: `<video>`/`<audio>` with a
    /// fetchable source (its bytes are packed). Others are pixels (`opaque`). Live, none: see
    /// [`Self::live`].
    fn is_synced_media(&self, id: u32) -> bool {
        !self.live()
            && self.mirror.tag(id).is_some_and(|t| t.eq_ignore_ascii_case("video") || t.eq_ignore_ascii_case("audio"))
            && self.media_source(id).is_some_and(|s| is_http(&s))
    }

    /// A live session (`RecordOpts::tile_budget`): every video is pixels, a real-time track,
    /// and the page's sound is captured whole; no media file is packed or replayed.
    fn live(&self) -> bool {
        self.opts.tile_budget.is_some()
    }

    /// What a media element plays: its `currentSrc` (from its own playback read, else from
    /// `DOMSnapshot`), else, while the browser has not selected a resource yet, the source its
    /// markup declares. So whether a video is a packed file or pixels is decided the same way
    /// at every read, including one that lands before the selection.
    fn media_source(&self, id: u32) -> Option<String> {
        if let Some(src) = self.media_src_read.get(&id).or_else(|| self.values.media_src.get(&id)) {
            return Some(src.clone());
        }
        std::iter::once(&self.mirror).chain(self.child_frames.values()).find_map(|m| m.declared_media_src(id))
    }

    /// A playback state read at `t` for `id` (reason `k`): emitted, and kept for keyframes.
    fn media_sampled(&mut self, id: u32, t: u64, k: MediaKind, v: &Value) {
        // The same read says what the element plays (DOMSnapshot omits it for <audio>).
        match v.get("src").and_then(|s| s.as_str()).filter(|s| !s.is_empty()) {
            Some(src) => {
                self.media_src_read.insert(id, src.to_string());
            }
            None => {
                self.media_src_read.remove(&id);
            }
        }
        let num = |key: &str| v.get(key).and_then(|x| x.as_f64());
        // Whether it plays its own sound, from the same read (every media element's events are
        // read, packed or not).
        let playing = v.get("p").and_then(|x| x.as_bool()) == Some(false);
        let muted = v.get("muted").and_then(|x| x.as_bool()) == Some(true);
        if playing && !muted && num("vol").is_none_or(|x| x > 0.0) {
            self.sounding.insert(id);
        } else {
            self.sounding.remove(&id);
        }
        if !self.is_synced_media(id) {
            return;
        }
        let ev = MediaEvent {
            epoch: self.epoch,
            id,
            k,
            ct: num("ct").unwrap_or(0.0),
            p: v.get("p").and_then(|x| x.as_bool()).unwrap_or(true),
            r: num("r").unwrap_or(1.0),
            vol: num("vol"),
            muted: v.get("muted").and_then(|x| x.as_bool()),
            extra: Default::default(),
        };
        if matches!(k, MediaKind::Pause | MediaKind::Seeked) {
            // The presented frame settles a moment later: read it again.
            self.media_due.insert(id, t + 150);
        }
        self.media.insert(id, (t, ev.clone()));
        self.push(t, EventPayload::Media(ev));
    }

    /// Media state at `t` extrapolated from the latest sample (position advances while playing).
    fn media_state_at(&self, id: u32, t: u64) -> Option<MediaEvent> {
        let (ts, ev) = self.media.get(&id)?;
        let mut ev = MediaEvent { k: MediaKind::Time, epoch: self.epoch, ..ev.clone() };
        if !ev.p {
            ev.ct += t.saturating_sub(*ts) as f64 / 1000.0 * ev.r;
        }
        Some(ev)
    }

    /// Reads for media elements due a sample: newly seen ones, settling ones, and a drift
    /// sample about once a second while playing.
    fn media_reads(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        let Some(ctx) = self.iso_ctx else { return Vec::new() };
        if self.shown.is_none() {
            return Vec::new();
        }
        let mut ids: Vec<u32> = Vec::new();
        // Every media element is read once; the read tells whether its source is packable.
        for id in self.mirror.elements_by_tag("video").into_iter().chain(self.mirror.elements_by_tag("audio")) {
            if self.media_seen.insert(id) {
                self.media_due.insert(id, now_ms);
            }
        }
        self.media_due.retain(|id, due| {
            if *due <= now_ms {
                ids.push(*id);
                false
            } else {
                true
            }
        });
        if now_ms >= self.last_media_sample + 1000 {
            self.last_media_sample = now_ms;
            ids.extend(self.media.iter().filter(|(_, (_, e))| !e.p).map(|(id, _)| *id));
        }
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|id| self.mirror.nodes.contains_key(id));
        ids.into_iter()
            .map(|id| {
                CdpCommand::new(
                    "DOM.resolveNode",
                    json!({ "backendNodeId": self.page_backend(id), "executionContextId": ctx, "objectGroup": OBJECT_GROUP }),
                    Followup::MediaObject { id, t: now_ms },
                )
            })
            .collect()
    }

    /// The focus state (`focus` + `fv`) as a pointer-move event at `t`. Nothing focused is stated
    /// as the document (`focus: 0`): a pointer event without `focus` leaves it unchanged.
    fn emit_focus(&mut self, t: u64) {
        let (x, y) = self.last_ptr;
        let epoch = self.epoch;
        let (focus, fv) = (Some(self.focus.unwrap_or(0)), self.focus_visible);
        self.push(
            t,
            EventPayload::Ptr(PtrEvent {
                epoch,
                k: PtrKind::Move,
                x,
                y,
                id: None,
                sel: None,
                label: None,
                hover: None,
                focus,
                tx: None,
                ty: None,
                loc: None,
                fv,
                extra: Default::default(),
            }),
        );
    }

    /// The recorded node a `DOM.getNodeForLocation` result names.
    fn hit(&self, result: Result<&Value, ()>) -> Option<u32> {
        result
            .ok()
            .and_then(|r| r.get("backendNodeId"))
            .and_then(|b| b.as_u64())
            .and_then(|b| self.ids.get(MAIN, b))
            .filter(|id| self.mirror.nodes.contains_key(id))
    }

    /// Reads what is under the pointer again if it may have changed and no read of it is in
    /// flight (that one re-probes when it lands).
    fn probe_hover(&mut self, t: u64) -> Vec<CdpCommand> {
        if !self.hover_stale || self.hover_probe > 0 || !self.ptr_seen {
            return Vec::new();
        }
        self.hover_stale = false;
        self.hover_probe += 1;
        vec![self.hit_test(Followup::Hover { t })]
    }

    /// Hit test at the pointer. The pointer is in viewport coordinates and
    /// `DOM.getNodeForLocation` takes document ones: the window scroll as last read is added (a
    /// scroll not read yet is, when its read stales the hover and this runs again).
    fn hit_test(&self, followup: Followup) -> CdpCommand {
        let (x, y) = self.last_ptr;
        let (sx, sy) = self.win_scroll;
        CdpCommand::new(
            "DOM.getNodeForLocation",
            json!({ "x": (x + sx).round() as i64, "y": (y + sy).round() as i64, "includeUserAgentShadowDOM": false, "ignorePointerEventsNone": true }),
            followup,
        )
    }

    /// The interaction state after a keyframe, in one pointer event: the hover chain, the pressed
    /// element (a `d` on it) and the focus, as last stated, of nodes in the new state.
    fn restate_pointer(&mut self, t: u64) {
        let live = |id: &u32| self.mirror.nodes.contains_key(id);
        let hover: Vec<u32> = self.hover.iter().copied().filter(live).collect();
        let pressed = self.pressed.filter(live);
        if hover.is_empty() && pressed.is_none() && self.focus.is_none() {
            return;
        }
        let (x, y) = self.last_ptr;
        let epoch = self.epoch;
        let (focus, fv) = (self.focus, self.focus.and(self.focus_visible));
        self.push(
            t,
            EventPayload::Ptr(PtrEvent {
                epoch,
                k: if pressed.is_some() { PtrKind::Down } else { PtrKind::Move },
                x,
                y,
                id: pressed,
                sel: None,
                label: None,
                hover: Some(hover),
                focus,
                tx: None,
                ty: None,
                loc: None,
                fv,
                extra: Default::default(),
            }),
        );
    }

    /// Some of `changed` is not explained (at or below it) by a change that events handled so
    /// far marked: the event-driven reads would have missed it.
    fn unexplained(&self, changed: &HashSet<u32>) -> bool {
        // Synthetic nodes (sheet text, frame wrappers) are tracked by their own events (CSS,
        // child sessions), not DOM events.
        let changed: Vec<u32> = changed.iter().copied().filter(|c| !self.ids.is_synthetic(*c)).collect();
        let marks: Vec<u32> = self
            .dirty
            .trees
            .iter()
            .chain(self.dirty.nodes.iter())
            .copied()
            .chain(self.dirty.children.iter().filter_map(|s| self.child_sessions.get(s)).filter_map(|f| self.frame_owner(f)))
            .collect();
        changed.iter().any(|c| !marks.iter().any(|m| self.mirror.is_within(*m, *c)))
    }

    /// Drops the live values of a node that left the state.
    fn note_status(&mut self, url: &str, response: &Value) {
        if is_success(response) {
            self.unsuccessful.remove(url);
        } else {
            self.unsuccessful.insert(url.to_string());
        }
    }

    /// A CSS animation the engine started or changed (`Animation.Animation`): its timing as state,
    /// keyed by its element and name. Script-made animations (`WebAnimation`) have no counterpart
    /// in a replay, which runs no script.
    fn on_animation(&mut self, a: &Value, now_ms: u64) -> Vec<CdpCommand> {
        let kind = a.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let (Some(aid), Some(node)) = (a.get("id").and_then(|i| i.as_str()), a.pointer("/source/backendNodeId").and_then(|n| n.as_u64())) else {
            return Vec::new();
        };
        let Some(node) = self.ids.get(MAIN, node) else {
            self.defer(node, DeferredMsg::Animation(a.clone(), now_ms));
            return Vec::new();
        };
        if kind == "CSSTransition" {
            return self.on_transition(a, node, now_ms);
        }
        if kind != "CSSAnimation" {
            return Vec::new();
        }
        let name = a.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
        // A scroll- or view-driven animation (`animation-timeline: scroll()/view()`) has no time:
        // its progress is its scroller's offset, which is recorded state. Only animations on the
        // document timeline are timed.
        if a.get("viewOrScrollTimeline").is_some_and(|v| !v.is_null()) {
            self.anim_keys.remove(aid);
            if self.anims.remove(&(node, name)).is_some() {
                self.dirty.other = true;
                self.dirty.since.get_or_insert(now_ms);
            }
            return Vec::new();
        }
        let ct = a.get("currentTime").and_then(|c| c.as_f64());
        let rate = a.get("playbackRate").and_then(|r| r.as_f64()).unwrap_or(1.0);
        let paused = a.get("pausedState").and_then(|p| p.as_bool()).unwrap_or(false)
            || a.get("playState").and_then(|p| p.as_str()) == Some("paused");
        let ms = |v: f64| (v * 10.0).round() / 10.0;
        let state = if paused || rate == 0.0 {
            (ms(ct.unwrap_or(0.0)), 0.0)
        } else {
            (ms(now_ms as f64 - ct.unwrap_or(0.0) / rate), rate)
        };
        let key = (node, name);
        self.anim_keys.insert(aid.to_string(), key.clone());
        if self.anims.get(&key) != Some(&state) {
            self.anims.insert(key, state);
            self.dirty.other = true;
            self.dirty.since.get_or_insert(now_ms);
        }
        Vec::new()
    }

    /// A CSS transition started: its timing from the engine's report, its values (the from and to
    /// keyframes the engine computed) read next in the isolated world, with native getters.
    fn on_transition(&mut self, a: &Value, node: u32, now_ms: u64) -> Vec<CdpCommand> {
        let name = a.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string();
        let rate = a.get("playbackRate").and_then(|r| r.as_f64()).filter(|r| *r > 0.0).unwrap_or(1.0);
        let ct = a.get("currentTime").and_then(|c| c.as_f64()).unwrap_or(0.0);
        let num = |k: &str| a.pointer(&format!("/source/{k}")).and_then(|v| v.as_f64()).unwrap_or(0.0);
        let tr = Transition {
            id: node,
            p: String::new(),
            t: ((now_ms as f64 - ct / rate) * 10.0).round() / 10.0,
            d: num("duration"),
            delay: num("delay"),
            e: String::new(),
            from: String::new(),
            to: String::new(),
            span: None,
            extra: Default::default(),
        };
        let mut params = json!({ "backendNodeId": self.page_backend(node), "objectGroup": OBJECT_GROUP });
        if let Some(ctx) = self.iso_ctx {
            params["executionContextId"] = json!(ctx);
        }
        vec![CdpCommand::new("DOM.resolveNode", params, Followup::TransObject { tr: Box::new(tr), name })]
    }

    fn forget_values(&mut self, id: u32) {
        self.value_objs.remove(&id);
        self.values.inputs.remove(&id);
        self.values.current_src.remove(&id);
        self.values.media_src.remove(&id);
        self.values.el_scroll.remove(&id);
        self.values.sizes.remove(&id);
        self.anims.retain(|(n, _), _| *n != id);
        self.trans.retain(|(n, _), _| *n != id);
        self.vstyle.remove(&id);
        self.canvas_hash.remove(&id);
        self.canvas_latest.remove(&id);
        self.media.remove(&id);
        self.media_due.remove(&id);
        self.media_src_read.remove(&id);
        self.media_seen.remove(&id);
    }

    /// Live values of one node, read by the engine in the isolated world (native getters the
    /// page cannot patch): the per-node form of what `DOMSnapshot` gives for the whole page.
    fn apply_value(&mut self, id: u32, v: &Value) {
        let Some(tag) = self.mirror.tag(id).map(|t| t.to_ascii_lowercase()) else { return };
        match tag.as_str() {
            "input" | "textarea" => {
                let ty = self.mirror.attr(id, "type").unwrap_or("").to_ascii_lowercase();
                if let Some(c) = v.get("c").and_then(|c| c.as_bool()) {
                    self.values.inputs.insert(id, InputState { id, val: None, chk: Some(c), sel: None, extra: Default::default() });
                } else if let Some(val) = v.get("v").and_then(|s| s.as_str())
                    && ty != "hidden"
                {
                    // Sensitive by the state as known, or by what this very read saw: a script
                    // may make a field a password and fill it before its attribute change is read.
                    let read_sensitive = super::mirror::is_sensitive(v.get("t").and_then(|t| t.as_str()), v.get("ac").and_then(|a| a.as_str()));
                    let val = if read_sensitive || is_sensitive_field(&self.mirror, id) { mask(val) } else { val }.to_string();
                    self.values.inputs.insert(id, InputState { id, val: Some(val), chk: None, sel: None, extra: Default::default() });
                }
            }
            "select" => match v.get("s").and_then(|s| s.as_i64()).filter(|s| *s >= 0) {
                Some(i) => {
                    self.values.inputs.insert(id, InputState { id, val: None, chk: None, sel: Some(i as usize), extra: Default::default() });
                }
                None => {
                    self.values.inputs.remove(&id);
                }
            },
            "img" => match v.get("src").and_then(|s| s.as_str()).filter(|u| is_http(u)) {
                Some(u) => {
                    self.values.current_src.insert(id, u.to_string());
                }
                None => {
                    self.values.current_src.remove(&id);
                }
            },
            "video" | "audio" => match v.get("src").and_then(|s| s.as_str()).filter(|u| !u.is_empty()) {
                Some(u) => {
                    self.values.media_src.insert(id, u.to_string());
                }
                None => {
                    self.values.media_src.remove(&id);
                }
            },
            _ => {}
        }
        let x = v.get("x").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let y = v.get("y").and_then(|y| y.as_f64()).unwrap_or(0.0);
        if (x == 0.0 && y == 0.0) || (tag == "html" && (x, y) == self.win_scroll) {
            self.values.el_scroll.remove(&id);
        } else {
            self.values.el_scroll.insert(id, (x, y));
        }
    }

    /// Is the current document ready for its first keyframe? When the remote browser has
    /// painted it, with the texts of the stylesheets it has (engine reads on the same machine,
    /// milliseconds): a keyframe without them would hold empty `<style>`s the player cannot
    /// gate on.
    fn ready(&self) -> bool {
        self.painted && !self.first_sheet_reads_pending()
    }

    fn on_painted(&mut self) {
        if self.painted {
            return;
        }
        self.painted = true;
        super::trace(|| json!({ "ev": "painted", "gen": self.doc_gen, "reading": self.read.is_some() }));
        if !self.shown_current() {
            self.ready_kick = true;
        }
    }

    /// A sheet is being read for the first time (its text is not known yet). Re-reads of a sheet
    /// already read do not count: a page that changes a sheet continuously would never be ready.
    fn first_sheet_reads_pending(&self) -> bool {
        self.sheets_reading.iter().any(|sid| self.sheets.get(sid).is_some_and(|s| s.text.is_none()))
    }

    /// A consistent full state was read at `now_ms` (its start): emit a keyframe or the diff
    /// against what is shown.
    fn accept_state(&mut self, mirror: Mirror, values: Option<Value>, child_values: Vec<(String, Value)>, now_ms: u64) -> Vec<CdpCommand> {
        self.stats.last_nodes = mirror.nodes.len() + self.child_frames.values().map(|m| m.nodes.len()).sum::<usize>();
        let mut old = std::mem::replace(&mut self.mirror, mirror);
        // Nodes this read no longer has stay describable for late-resolved interactions.
        self.mirror.removed = std::mem::take(&mut old.removed);
        for (id, n) in old.nodes {
            if !self.mirror.nodes.contains_key(&id) {
                self.mirror.remember_removed(id, n);
            }
        }
        let mut merged = values
            .as_ref()
            .map(|v| self.parse_values(&self.mirror, v, &|b| self.ids.get(MAIN, b)))
            .unwrap_or_default();
        for (frame, v) in &child_values {
            if let Some(m) = self.child_frames.get(frame) {
                let ids = &self.ids;
                let part = self.parse_values(m, v, &|b| ids.get(frame, b));
                merged.inputs.extend(part.inputs);
                merged.current_src.extend(part.current_src);
                merged.media_src.extend(part.media_src);
                merged.el_scroll.extend(part.el_scroll);
                merged.sizes.extend(part.sizes);
            }
        }
        self.values = merged;
        self.known_tags = self.mirror.custom_tags().into_iter().collect();
        self.known_tags.extend(self.child_frames.values().flat_map(|m| m.custom_tags()));
        let mut cmds = self.read_unread_sheets();
        if self.top_dirty {
            self.top_dirty = false;
            cmds.push(CdpCommand::new("DOM.getTopLayerElements", json!({}), Followup::TopLayer));
        }
        let Some(root) = self.mirror.root else {
            return cmds;
        };
        // The tab's initial empty document stands in until the requested page commits; unless
        // the requested page is that document (then it is the page, ready as it is).
        if self.mirror.document_url() == "about:blank" && self.opts.url.as_deref().is_some_and(|u| u != "about:blank") && self.kf_count == 0 {
            return cmds;
        }
        let doc_gen = self.accepting_gen;
        let new_doc = self.shown.as_ref().is_none_or(|s| s.root != root || s.doc_gen != doc_gen);
        if new_doc {
            // A top-level commit overtook this read (it started on the previous document and may
            // have read the new one): it can't say which document it saw. The read the commit
            // triggered starts the document, so one load is one page.
            if doc_gen != self.doc_gen {
                return cmds;
            }
            if !self.ready() {
                // Nothing partial is recorded: the readiness signals (the paint, the sheets)
                // bring the next read.
                self.awaiting_ready = true;
                return cmds;
            }
            self.awaiting_ready = false;
            self.emit_kf(KfReason::NewDocument, now_ms);
        } else if self.kf_due
            || now_ms >= self.last_kf_t + self.opts.keyframe_interval_ms.max(500)
            || self.muts_since_kf >= 500
        {
            self.emit_kf(KfReason::Refresh, now_ms);
        } else {
            self.tiles_retarget(now_ms);
            let check_drift = self.drift_check && !self.dirty.full;
            self.emit_diff(now_ms, check_drift);
        }
        self.drift_check = false;
        cmds.append(&mut self.tile_cmds);
        cmds
    }

    fn emit_kf(&mut self, reason: KfReason, t: u64) {
        let Some(frame) = self.current_frame() else {
            return;
        };
        self.tiles_retarget(t);
        let Some(root) = self.mirror.root else {
            return;
        };
        self.last_t = self.last_t.max(t);
        if reason == KfReason::NewDocument {
            if self.kf_count > 0 {
                self.epoch += 1;
            }
            self.pages.push(PageEntry {
                t,
                url: frame.url.clone(),
                title: frame.title.clone(),
                epoch: self.epoch,
                extra: Default::default(),
            });
            if self.kf_count > 0 {
                let epoch = self.epoch;
                self.push(
                    t,
                    EventPayload::Nav(NavEvent {
                        epoch,
                        url: frame.url.clone(),
                        title: frame.title.clone(),
                        kind: NavKind::Load,
                        extra: Default::default(),
                    }),
                );
            }
        }
        let epoch = self.epoch;
        self.shown = Some(Shown {
            root,
            doc_gen: self.accepting_gen,
            // (Without the frames' fonts: a change of those is no change of the tree.)
            tree: {
                let mut t = frame.tree.clone();
                set_frame_fonts(&mut t, &BTreeMap::new());
                t
            },
            inputs: self.values.inputs.clone(),
            el_scroll: self.values.el_scroll.clone(),
            sizes: self.values.sizes.clone(),
            anims: self.anims.clone(),
            trans: self.trans.clone(),
            vstyle: self.vstyle.clone(),
            fonts: frame.fonts.clone(),
            frame_fonts: self.frame_fonts(),
            webfonts: frame.webfonts.clone(),
            win_scroll: self.win_scroll,
            top_layer: self.top_layer.clone(),
            vp: frame.vp.clone(),
        });
        self.push(t, EventPayload::Kf(KfEvent { epoch, frame, extra: Default::default() }));
        // Element scroll offsets are not part of a frame snapshot; replay them after it.
        let scrolls: Vec<(u32, (f64, f64))> = self.values.el_scroll.iter().map(|(k, v)| (*k, *v)).collect();
        for (id, (x, y)) in scrolls {
            self.push(t, EventPayload::Scr(ScrEvent { epoch, id, x, y, extra: Default::default() }));
        }
        // A keyframe is the full state: canvas pixels, interaction state and media playback are not in the
        // tree, so they are re-stated right after it (seeking to any later time never depends on
        // older events). A canvas's pixels come from one source: its tile track when tiles are
        // on (the capture forces a key frame at this `t`), else its `can` bitmap.
        if let Some(tc) = self.tiles.as_mut() {
            tc.on_keyframe(t);
            self.drain_tiles();
        }
        let mut canvases: Vec<(u32, (String, u32, u32))> = self
            .canvas_latest
            .iter()
            .filter(|(id, _)| self.mirror.nodes.contains_key(id) || self.child_frames.values().any(|m| m.nodes.contains_key(id)))
            .map(|(id, v)| (*id, v.clone()))
            .collect();
        canvases.sort_by_key(|(id, _)| *id);
        for (id, (asset, w, h)) in canvases {
            self.push(t, EventPayload::Can(domcast_format::CanEvent { epoch, id, asset, w, h, extra: Default::default() }));
        }
        self.restate_pointer(t);
        let mut media: Vec<u32> = self.media.keys().copied().filter(|id| self.is_synced_media(*id)).collect();
        media.sort_unstable();
        for id in media {
            if let Some(ev) = self.media_state_at(id, t) {
                self.push(t, EventPayload::Media(ev));
            }
        }
        self.kf_count += 1;
        self.stats.keyframes += 1;
        self.kf_due = false;
        self.last_kf_t = t;
        self.muts_since_kf = 0;
    }

    /// Diff of a full read against what is shown, stamped `t` (the read's start).
    fn emit_diff(&mut self, t: u64, check_drift: bool) {
        let Some(next) = self.serialize_root() else {
            return;
        };
        let Some(shown) = self.shown.as_mut() else {
            return;
        };
        let m: MutEvent = diff_trees(&shown.tree, &next, self.epoch);
        // The read's result is handled only after every event that preceded it on the wire
        // (ordered sends): each change it found must be explained by a change those events
        // marked (at the node or below it). Whatever is unexplained, the event-driven reads
        // missed: drift (this diff corrects it). No clock involved, only the wire order.
        let changed: Option<HashSet<u32>> = (check_drift && !(m.add.is_empty() && m.rem.is_empty() && m.txt.is_empty())).then(|| {
            let mut changed: HashSet<u32> = m.add.iter().map(|a| a.p).collect();
            changed.extend(m.txt.iter().map(|(id, _)| *id));
            let removed: HashSet<u32> = m.rem.iter().copied().collect();
            changed.extend(parents_of(&shown.tree, &removed));
            changed
        });
        shown.tree = next;
        if changed.is_some_and(|c| self.unexplained(&c)) {
            self.stats.drift += 1;
        }
        self.emit_changes(m, t);
    }

    /// Diff of a subtree read: only `units` are serialized and diffed (each replaces its
    /// counterpart in the shown tree), and `alone` nodes only by their own content.
    fn emit_subtree_diff(&mut self, units: &[u32], alone: &[u32], t: u64, check_drift: bool) {
        // Decided before anything is touched: a unit missing from the shown tree or the state,
        // or units nested in the shown tree (a move the shown tree does not reflect yet), diff
        // the whole document instead.
        let consistent = self.shown.as_ref().is_some_and(|shown| {
            units.iter().all(|u| self.mirror.nodes.contains_key(u))
                && units.iter().all(|u| {
                    let Some(node) = find(&shown.tree, *u) else { return false };
                    units.iter().all(|v| v == u || find(node, *v).is_none())
                })
        });
        if !consistent {
            return self.emit_diff(t, false);
        }
        let vp = self.vp();
        let ctx = Ctx {
            sheets: &self.sheets,
            sheet_by_owner: &self.sheet_by_owner,
            current_src: &self.values.current_src,
            undefined_tags: &self.undefined_tags,
            children: &self.child_frames,
            vp,
        };
        let Some(shown) = self.shown.as_mut() else {
            return;
        };
        let mut m = MutEvent {
            epoch: self.epoch,
            ..Default::default()
        };
        let mut whole = false;
        for &u in units {
            let Some(prev) = find_mut(&mut shown.tree, u) else {
                whole = true;
                break;
            };
            let parent_ns = match prev {
                DomNode::Element { ns: Some(Namespace::Math), tag, .. } if tag != "math" => Some(Namespace::Math),
                _ => None,
            };
            let Some(next) = self.mirror.serialize(u, &ctx, &mut self.ids, parent_ns) else {
                whole = true;
                break;
            };
            diff_subtree_into(prev, &next, &mut m);
            *prev = next;
        }
        if !whole {
            for &id in alone {
                let Some(node) = find_mut(&mut shown.tree, id) else { continue };
                match (node, self.mirror.nodes.get(&id).map(|n| &n.kind)) {
                    (DomNode::Text { text, .. } | DomNode::Comment { text, .. }, Some(Kind::Text(now) | Kind::Comment(now))) => {
                        if text != now {
                            m.txt.push((id, now.clone()));
                            *text = now.clone();
                        }
                    }
                    (DomNode::Element { attrs, .. }, _) => {
                        if let Some(now) = self.mirror.serialized_attrs(id, &ctx) {
                            diff_attrs(id, attrs, &now, &mut m);
                            *attrs = now;
                        }
                    }
                    _ => {}
                }
            }
        }
        if whole {
            // A unit the state cannot serialize: diff the whole document.
            return self.emit_diff(t, false);
        }
        // An added node still live elsewhere in the shown tree moved (its old parent is not
        // re-read in this batch): remove the stale instance, in the shown tree and in the
        // mutation (`rem` applies before `add`), so nothing is ever shown twice.
        let mut added = HashSet::new();
        for a in &m.add {
            collect_ids(&a.n, &mut added);
        }
        self.elements_added |= m.add.iter().any(|a| matches!(a.n, DomNode::Element { .. }));
        if !added.is_empty() {
            let fresh: HashSet<u32> = units.iter().copied().collect();
            for id in remove_stale(&mut shown.tree, &added, &fresh) {
                m.rem.push(id);
            }
        }
        m.rem.sort_unstable();
        m.rem.dedup();
        if check_drift && !(m.add.is_empty() && m.rem.is_empty() && m.txt.is_empty()) {
            // A heartbeat chunk found structure that no event handled before its result marked
            // (same rule as full reads): drift.
            let mut changed: HashSet<u32> = m.add.iter().map(|a| a.p).collect();
            changed.extend(m.txt.iter().map(|(id, _)| *id));
            changed.extend(m.rem.iter().filter_map(|id| self.mirror.node(*id).and_then(|n| n.parent)));
            if self.unexplained(&changed) {
                self.stats.drift += 1;
            }
        }
        self.emit_changes(m, t);
    }

    /// Emits a structure diff plus every other state class that changed since what is shown
    /// (top layer, input values, scroll offsets, viewport), at `t`.
    fn emit_changes(&mut self, mut m: MutEvent, t: u64) {
        let vp = self.vp();
        // A frame this adds comes with its fonts.
        let frame_fonts = self.frame_fonts();
        let mut with = HashSet::new();
        for a in &mut m.add {
            with.extend(set_frame_fonts(&mut a.n, &frame_fonts));
        }
        let Some(shown) = self.shown.as_mut() else {
            return;
        };
        let epoch = self.epoch;
        if shown.top_layer != self.top_layer {
            m.top = Some(self.top_layer.clone());
        }
        shown.top_layer = self.top_layer.clone();
        let inputs: Vec<InputState> = self
            .values
            .inputs
            .values()
            .filter(|i| shown.inputs.get(&i.id) != Some(*i))
            .cloned()
            .collect();
        shown.inputs = self.values.inputs.clone();
        for (id, wh) in &self.values.sizes {
            if shown.sizes.get(id) != Some(wh) {
                m.size.push((*id, Some(*wh)));
            }
        }
        for id in shown.sizes.keys() {
            if !self.values.sizes.contains_key(id)
                && (self.mirror.nodes.contains_key(id) || self.child_frames.values().any(|c| c.nodes.contains_key(id)))
            {
                m.size.push((*id, None));
            }
        }
        shown.sizes = self.values.sizes.clone();
        for (key, v) in &self.anims {
            if shown.anims.get(key) != Some(v) && self.mirror.nodes.contains_key(&key.0) {
                m.anim.push((key.0, key.1.clone(), Some(*v)));
            }
        }
        for key in shown.anims.keys() {
            if !self.anims.contains_key(key) && self.mirror.nodes.contains_key(&key.0) {
                m.anim.push((key.0, key.1.clone(), None));
            }
        }
        shown.anims = self.anims.iter().filter(|((id, _), _)| self.mirror.nodes.contains_key(id)).map(|(k, v)| (k.clone(), *v)).collect();
        for (id, css) in &self.vstyle {
            if shown.vstyle.get(id) != Some(css) && self.mirror.nodes.contains_key(id) {
                m.vstyle.push((*id, css.clone()));
                shown.vstyle.insert(*id, css.clone());
            }
        }
        if shown.fonts.as_ref() != self.fonts.css() && self.fonts.css().is_some() {
            m.fonts = self.fonts.css().cloned();
            shown.fonts = m.fonts.clone();
        }
        m.frame_fonts = frame_fonts.iter().filter(|(id, css)| shown.frame_fonts.get(id) != Some(css) && !with.contains(id)).map(|(id, css)| (*id, css.clone())).collect();
        shown.frame_fonts = frame_fonts;
        if shown.webfonts != self.webfonts {
            shown.webfonts = self.webfonts.clone();
            m.webfonts = Some(shown.webfonts.clone());
        }
        for (key, tr) in &self.trans {
            if shown.trans.get(key) != Some(tr) && self.mirror.nodes.contains_key(&tr.id) {
                m.tr.push(tr.clone());
                shown.trans.insert(key.clone(), tr.clone());
            }
        }
        let mut scrolls: Vec<(u32, f64, f64)> = self
            .values
            .el_scroll
            .iter()
            .filter(|(id, v)| shown.el_scroll.get(id) != Some(*v))
            .map(|(id, (x, y))| (*id, *x, *y))
            .collect();
        for id in shown.el_scroll.keys() {
            if !self.values.el_scroll.contains_key(id)
                && m.add.iter().all(|a| a.n.id() != *id)
                && (self.mirror.nodes.contains_key(id) || self.child_frames.values().any(|c| c.nodes.contains_key(id)))
            {
                scrolls.push((*id, 0.0, 0.0));
            }
        }
        shown.el_scroll = self.values.el_scroll.clone();
        if shown.win_scroll != self.win_scroll {
            shown.win_scroll = self.win_scroll;
            scrolls.push((0, self.win_scroll.0, self.win_scroll.1));
        }
        let vp_changed = shown.vp != vp;
        shown.vp = vp.clone();

        self.last_t = self.last_t.max(t);
        if vp_changed {
            self.push(t, EventPayload::Vp(VpEvent { w: vp.w, h: vp.h, dpr: vp.dpr, extra: Default::default() }));
        }
        if !m.is_empty() {
            self.muts_since_kf += 1;
            self.stats.mutations += 1;
            self.push(t, EventPayload::Mut(m));
        }
        for i in inputs {
            self.push(t, EventPayload::Inp(InpEvent { epoch, id: i.id, val: i.val, chk: i.chk, sel: i.sel, extra: Default::default() }));
        }
        // The offsets read are the state after the last scroll the page reported before this read.
        let st = self.read_scroll_t.take().filter(|s| *s < t).unwrap_or(t);
        for (id, x, y) in scrolls {
            self.push(st, EventPayload::Scr(ScrEvent { epoch, id, x, y, extra: Default::default() }));
        }
    }

    /// Periodic work: state reads (triggered, coalesced, adaptive; plus a heartbeat), font
    /// readiness, canvas frames. Call every ~50-100 ms from the host.
    /// While paused no state read starts (changes are still marked and read on resume). A
    /// host that acts on the page (e.g. dispatches input) can pause, wait until
    /// [`read_in_flight`](Self::read_in_flight) is false, act, and resume: every read is then
    /// wholly before or wholly after its action.
    pub fn set_reads_paused(&mut self, paused: bool, now_ms: u64) {
        if paused {
            if !self.reads_paused(now_ms) {
                self.pauses = 0;
                self.pause_since = now_ms;
            }
            self.pauses += 1;
        } else {
            self.pauses = self.pauses.saturating_sub(1);
        }
    }

    /// Pauses are counted (several hosts may pause at once) and are a lease: one never
    /// released (its holder went away) expires after `PAUSE_LEASE_MS`, so reads cannot stay
    /// paused for good.
    fn reads_paused(&self, now_ms: u64) -> bool {
        self.pauses > 0 && now_ms < self.pause_since + PAUSE_LEASE_MS
    }

    pub fn answers_dialogs(&self) -> bool {
        self.opts.answer_dialogs
    }

    /// The JS dialog the page shows, if any: `{type, message, default, url}`.
    pub fn dialog(&self) -> Option<Value> {
        self.dialog.clone()
    }

    /// The page's JS dialog opened (`open`: `Page.javascriptDialogOpening` params) or closed
    /// (`closed`: `Page.javascriptDialogClosed` params). Browser UI, not DOM: recorded as a
    /// `dialog` mark (`data`: `{type, message, default}` when it opens, `{closed, accept, text}`
    /// when it closes). While it is open the page's main thread answers nothing, so no state
    /// read starts (state, not a timer); its close asks for one.
    pub fn set_dialog(&mut self, open: Option<&Value>, closed: Option<&Value>, now_ms: u64) {
        match (open, &self.dialog) {
            (Some(p), None) => {
                let d = json!({ "type": p.get("type"), "message": p.get("message"), "default": p.get("defaultPrompt"), "url": p.get("url") });
                let t = self.stamp(now_ms);
                let label = p.get("message").and_then(|m| m.as_str()).map(String::from);
                let shown = json!({ "type": d["type"], "message": d["message"], "default": d["default"] });
                self.sink.on_dialog(Some(&shown));
                self.record_mark(t, "dialog".into(), label, None, None, Some(shown));
                self.dialog = Some(d);
            }
            (None, Some(_)) => {
                let t = self.stamp(now_ms);
                let c = closed.cloned().unwrap_or(Value::Null);
                self.sink.on_dialog(None);
                // What is under the pointer may have changed behind the dialog.
                self.hover_stale |= self.ptr_seen;
                self.record_mark(t, "dialog".into(), None, None, None, Some(json!({ "closed": true, "accept": c.get("result"), "text": c.get("userInput") })));
                self.dialog = None;
                self.trigger(now_ms);
            }
            _ => {}
        }
    }

    /// Where the read in flight stands, for diagnostics.
    pub fn read_debug(&self, now_ms: u64) -> Value {
        json!({
            "full": self.read.as_ref().map(|r| json!({ "index": r.index, "ageMs": now_ms.saturating_sub(r.started),
                "accepted": r.accepted.is_some(), "values": r.values.is_some(), "childQueue": r.child_queue.len(), "children": r.children.len() })),
            "subtree": self.subtree.as_ref().map(|r| json!({ "index": r.index, "ageMs": now_ms.saturating_sub(r.started), "childQueue": r.child_queue.len() })),
            "building": self.building.as_ref().map(|(slot, _, pending)| json!({ "slot": format!("{slot:?}"), "pending": pending })),
            "paused": self.reads_paused(now_ms), "pauses": self.pauses, "dirtyFull": self.dirty.full, "awaitingReady": self.awaiting_ready,
            "painted": self.painted, "sheetsReading": self.sheets_reading.len(),
            "started": self.stats.started, "reads": self.stats.reads, "childSessions": self.child_sessions.len(),
        })
    }

    /// The read in flight, for diagnostics: kind, index and start time (engine ms).
    pub fn read_in_flight_info(&self) -> Option<(&'static str, u64, u64)> {
        if let Some(r) = &self.read {
            return Some(("full", r.index, r.started));
        }
        self.subtree.as_ref().map(|r| ("subtree", r.index, r.started))
    }

    /// The top-level document generation: it changes with every top-level commit.
    pub fn doc_gen(&self) -> u64 {
        self.doc_gen
    }

    /// The host abandoned a chain of commands that read a document a top-level commit replaced
    /// (their answers would only describe the dead document, and may take long to come while
    /// the page swaps documents). Everything that waited on them is forgotten, and the new
    /// document's reads start as soon as it is ready.
    pub fn abandon_reads(&mut self, now_ms: u64) {
        super::trace(|| json!({ "ev": "abandon", "gen": self.doc_gen, "read": self.read.as_ref().map(|r| r.index), "subtree": self.subtree.as_ref().map(|r| r.index) }));
        self.read = None;
        self.subtree = None;
        self.building = None;
        self.held_kf = None;
        self.child_attempt = 0;
        self.child_first_hash = None;
        self.child_values = None;
        self.hover_probe = 0;
        self.canvas_inflight = 0;
        if let Some(tc) = self.tiles.as_mut() {
            tc.abandon();
        }
        self.flush_held();
        self.trigger(now_ms);
    }

    /// The host knows the page may have changed (e.g. it dispatched input): the next tick
    /// reads, even if no event marked anything dirty (then the read is nearly empty).
    pub fn request_read(&mut self) {
        self.read_requested = true;
    }

    pub fn tick(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        let mut cmds = Vec::new();
        // Font requests are read from full reads' snapshots: once the host's files are ready,
        // one asks again for those that came back before.
        if self.fonts.take_ready_retry() {
            self.trigger(now_ms);
        }
        if self.fonts.snap_due && self.fonts.snap_started.is_none() && now_ms >= self.fonts.snap_next {
            cmds.extend(self.font_snapshot_cmd(now_ms));
        }
        if self.read.is_none() && self.subtree.is_none() && !self.reads_paused(now_ms) && self.dialog.is_none() {
            // Held events go out now, unless a reported scroll is about to be read: then they go
            // out when this tick's read completes (every read emits what it held), after the
            // scroll offsets stamped at the report. If no read starts, they go out below.
            if self.scroll_t.is_none() {
                self.flush_held();
            }
            // A new document's state becomes its keyframe only once the browser painted it: a read
            // before that is discarded, and it would delay the read that counts by its whole cost
            // (and slow the page's own load meanwhile). Its read starts at the paint, while its
            // first sheet texts are still read; the read waits for them (`held_kf`).
            let shown = self.shown_current();
            if (self.dirty.full || (!shown && (self.ready_kick || now_ms >= self.last_full_end + HEARTBEAT_MS))) && (shown || self.painted) {
                cmds.extend(self.begin_read(now_ms));
            } else if self.shown_current() && (!self.dirty.is_empty() || self.read_requested) {
                cmds.extend(self.begin_subtree(now_ms));
            } else if self.shown_current() {
                // The heartbeat: one bounded chunk per idle tick, never a whole-page read, so a
                // subtree read waits behind at most one chunk whatever the page size. It checks
                // the event-driven path (drift); between its chunks, a tick reads the values no
                // event reports (every read does, see `value_set`).
                cmds.extend(self.begin_heartbeat_chunk(now_ms));
                if cmds.is_empty() && !self.value_set().is_empty() {
                    cmds.extend(self.begin_subtree_with(Dirty::default(), now_ms, false));
                }
            }
            self.read_requested = false;
            // No read in flight: nothing will emit what is held, so it goes out now. Nothing ever
            // waits longer than the next read.
            if self.read.is_none() && self.subtree.is_none() {
                self.flush_held();
            }
        }
        if self.dialog.is_none() {
            let sweep = std::mem::take(&mut self.sweep);
            cmds.extend(sweep.into_iter().map(|session| {
                CdpCommand::new("Page.getResourceTree", json!({}), Followup::ResourceTree { session: session.clone() }).on(session.as_deref())
            }));
        }
        // Sheets that changed while they were read (or that the heartbeat re-reads): a few per
        // tick, queued after this tick's state read, so a page with hundreds of sheets (or one
        // that edits them continuously) never keeps the state reads from starting.
        if !self.sheets_dirty.is_empty() && self.sheets_reading.len() < SHEET_READS_PER_TICK {
            let mut sids: Vec<String> = self.sheets_dirty.iter().filter(|s| !self.sheets_reading.contains(*s)).cloned().collect();
            sids.sort();
            sids.truncate(SHEET_READS_PER_TICK - self.sheets_reading.len());
            for sid in sids {
                self.sheets_dirty.remove(&sid);
                cmds.extend(self.read_sheet(&sid));
            }
        }
        if self.read.is_none() && self.subtree.is_none() {
            cmds.extend(self.media_reads(now_ms));
            // After the mutations and scrolls this tick's events stated, the hover they changed
            // (not while a JS dialog blocks the page: its close stales the hover again).
            if self.dialog.is_none() {
                let t = self.stamp(now_ms);
                cmds.extend(self.probe_hover(t));
            }
        }
        if let Some(tc) = self.tiles.as_mut() {
            let more = tc.tick(now_ms);
            cmds.extend(self.tile_commands(more));
        }
        if self.opts.canvas_fps > 0
            && self.tiles.is_none()
            && self.shown.is_some()
            && self.canvas_inflight == 0
            && now_ms >= self.last_canvas_t + 1000 / u64::from(self.opts.canvas_fps)
        {
            self.last_canvas_t = now_ms;
            for id in self.mirror.elements_by_tag("canvas").into_iter().take(16) {
                let mut params = json!({ "backendNodeId": self.page_backend(id), "objectGroup": OBJECT_GROUP });
                if let Some(ctx) = self.iso_ctx {
                    params["executionContextId"] = json!(ctx);
                }
                self.canvas_inflight += 1;
                cmds.push(CdpCommand::new("DOM.resolveNode", params, Followup::CanvasObject { id }));
            }
        }
        if now_ms >= self.last_release_t + 30_000
            && self.canvas_inflight == 0
            && self.sheets_reading.is_empty()
            && self.read.is_none()
        {
            self.last_release_t = now_ms;
            self.value_objs.clear();
            cmds.push(CdpCommand::new(
                "Runtime.releaseObjectGroup",
                json!({ "objectGroup": OBJECT_GROUP }),
                Followup::Ignore,
            ));
        }
        cmds
    }

    /// Final state read plus the resources renderers list as loaded that no network event
    /// reported (e.g. loaded before attach). Nothing is ever fetched outside the browser.
    pub fn finalize_commands(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        // A read in flight is superseded by the final read: what it held is emitted first.
        self.read = None;
        self.subtree = None;
        self.building = None;
        self.scroll_t = None;
        self.flush_held();
        // The final read starts now (not at the last emitted event: on a quiet page that was the
        // first keyframe, which misdated the final state and its read cost).
        // A page blocked by a JS dialog answers nothing (not even its resource tree): its last
        // state read stands, and the bytes already collected are the recording's.
        if self.dialog.is_some() {
            return Vec::new();
        }
        let mut cmds = self.begin_read(now_ms.max(self.last_t));
        // Events are no longer processed at stop: changes it finds are not drift.
        if let Some(read) = self.read.as_mut() {
            read.heartbeat = false;
        }
        cmds.extend([
            CdpCommand::new("Page.getResourceTree", json!({}), Followup::ResourceTree { session: None }),
        ]);
        // Child frames' renderers hold the exact bytes of what they loaded (e.g. map tiles).
        for session in self.child_sessions.keys() {
            cmds.push(
                CdpCommand::new("Page.getResourceTree", json!({}), Followup::ResourceTree { session: Some(session.clone()) })
                    .on(Some(session)),
            );
        }
        cmds
    }

    /// Feeds back a command result (`Err` = command failed); returns further commands to send.
    pub fn handle_response(&mut self, followup: Followup, result: Result<&Value, ()>, now_ms: u64) -> Vec<CdpCommand> {
        match followup {
            Followup::Ignore => Vec::new(),
            Followup::FrameTree => {
                if let Ok(r) = result
                    && let Some(id) = r.pointer("/frameTree/frame/id").and_then(|v| v.as_str())
                {
                    self.top_frame_id = Some(id.to_string());
                }
                Vec::new()
            }
            Followup::Navigate => {
                if let Some(err) = result.ok().and_then(|r| r.get("errorText")).and_then(|e| e.as_str()).filter(|e| !e.is_empty()) {
                    self.nav_error = Some(format!("{} ({err})", self.nav_url));
                    // A failed navigation paints nothing new: the failure path shows what is there.
                    self.on_painted();
                }
                Vec::new()
            }
            Followup::Painted => {
                if result.ok().and_then(|r| r.pointer("/result/value")).and_then(|v| v.as_bool()) == Some(true) {
                    self.on_painted();
                }
                Vec::new()
            }
            Followup::StructureA => match result.ok().and_then(|r| r.get("root").or_else(|| r.get("node"))) {
                Some(root) => {
                    // A getDocument (`root`) (re)establishes the document's node ids; a describe
                    // (`node`) reads the same document without touching them.
                    self.ids_from_read = result.ok().and_then(|r| r.get("root")).is_some();
                    if self.ids_from_read {
                        self.need_get_document = false;
                    }
                    self.structure_received(Slot::PageA, root, now_ms)
                }
                None => {
                    // The described root is gone (document replaced): establish it again.
                    self.need_get_document = true;
                    self.abort_read(now_ms);
                    Vec::new()
                }
            },
            Followup::Expand { slot } => self.expand_received(slot, result.ok(), now_ms),
            Followup::Subtree { root } => match result.ok().and_then(|r| r.get("node")) {
                Some(node) => self.structure_received(Slot::Tree(root), node, now_ms),
                // Gone: its parent's removal is (or will be) marked.
                None => Vec::new(),
            },
            Followup::NodeContent { id } => {
                if let (Some(read), Some(node)) = (self.subtree.as_mut(), result.ok().and_then(|r| r.get("node"))) {
                    read.nodes.push((id, node.clone()));
                }
                Vec::new()
            }
            Followup::TransObject { tr, name } => match result.ok().and_then(|r| r.pointer("/object/objectId")).and_then(|o| o.as_str()) {
                Some(oid) => vec![Self::call_on(oid, READ_TRANSITION_FN, vec![json!(name)], Followup::TransRead { tr })],
                None => Vec::new(),
            },
            Followup::TransRead { mut tr } => {
                let v = result.ok().and_then(|r| r.pointer("/result/value"));
                let s = |k: &str| v.and_then(|v| v.get(k)).and_then(|x| x.as_str()).map(str::to_string);
                if let (Some(p), Some(from), Some(to)) = (s("p"), s("from"), s("to")) {
                    tr.p = p;
                    tr.from = from;
                    tr.to = to;
                    tr.e = s("e").filter(|e| e != "linear").unwrap_or_default();
                    self.trans.insert((tr.id, tr.p.clone()), *tr);
                    self.dirty.other = true;
                    self.dirty.since.get_or_insert(now_ms);
                }
                Vec::new()
            }
            Followup::VideoStyleNodes { ids } => {
                let nids: Vec<u64> = result
                    .ok()
                    .and_then(|r| r.get("nodeIds"))
                    .and_then(|n| n.as_array())
                    .map(|a| a.iter().map(|n| n.as_u64().unwrap_or(0)).collect())
                    .unwrap_or_default();
                if nids.len() != ids.len() || nids[0] == 0 {
                    return Vec::new();
                }
                let style = |nid: u64, f: Followup| CdpCommand::new("CSS.getComputedStyleForNode", json!({ "nodeId": nid }), f).pipelined();
                let mut cmds = vec![style(nids[0], Followup::StyleDefaults)];
                cmds.extend(ids.iter().zip(&nids).skip(1).filter(|(_, n)| **n != 0).map(|(id, n)| style(*n, Followup::VideoStyleRead { id: *id })));
                cmds
            }
            Followup::StyleDefaults => {
                self.style_defaults = result.ok().map(computed_style).unwrap_or_default();
                Vec::new()
            }
            Followup::VideoStyleRead { id } => {
                // Every property the engine computed that differs from the defaults (a value
                // equal to the `<head>`'s is what the replay's element gets without it: inherited
                // from the same parent, or the initial value). A `url()` would point outside the
                // file, and custom properties style nothing by themselves.
                let Some(props) = result.ok().map(computed_style) else { return Vec::new() };
                let mut diff: Vec<(&String, &String)> = props
                    .iter()
                    .filter(|(k, v)| !k.starts_with("--") && !v.contains("url(") && self.style_defaults.get(*k) != Some(*v))
                    .collect();
                diff.sort();
                let css = diff.iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join(";");
                if self.vstyle.get(&id) != Some(&css) {
                    self.vstyle.insert(id, css);
                    self.dirty.other = true;
                }
                Vec::new()
            }
            Followup::BoxSize { id } => {
                // The border quad (CSS px, unrounded like the full read's bounds); `width`/`height` are integers.
                if let Some(q) = result.ok().and_then(|r| r.pointer("/model/border")).and_then(|q| q.as_array())
                    && q.len() == 8
                {
                    let c = |i: usize| q[i].as_f64().unwrap_or(0.0);
                    let px = |v: f64| (v * 100.0).round() / 100.0;
                    self.values.sizes.insert(id, (px(c(2) - c(0)), px(c(5) - c(1))));
                }
                Vec::new()
            }
            Followup::SubtreeStructureDone => {
                if let Ok(r) = result {
                    self.apply_metrics(r);
                }
                self.subtree_structure_done(now_ms)
            }
            Followup::ValueObject { id } => match result.ok().and_then(|r| r.pointer("/object/objectId")).and_then(|o| o.as_str()) {
                Some(oid) => {
                    if self.mirror.tag(id).is_some_and(is_form_value) {
                        self.value_objs.insert(id, oid.to_string());
                    }
                    vec![Self::call_on(oid, READ_VALUE_FN, Vec::new(), Followup::ValueRead { id })]
                }
                None => Vec::new(),
            },
            Followup::ValueBatch { ids } => {
                match result.ok().and_then(|r| r.pointer("/result/value")).and_then(|v| v.as_array()) {
                    Some(vals) if vals.len() == ids.len() => {
                        for (id, v) in ids.into_iter().zip(vals) {
                            if v.is_object() {
                                self.apply_value(id, v);
                            }
                        }
                    }
                    // Handles gone (released, new context): resolved again by the next read.
                    _ => {
                        for id in &ids {
                            self.value_objs.remove(id);
                        }
                        self.dirty.values.extend(ids);
                    }
                }
                Vec::new()
            }
            Followup::ValueRead { id } => {
                if let Some(v) = result.ok().and_then(|r| r.pointer("/result/value")).cloned()
                    && v.is_object()
                {
                    self.apply_value(id, &v);
                }
                Vec::new()
            }
            Followup::DefinedTags { tags } => {
                let undefined: HashSet<String> = result
                    .ok()
                    .and_then(|r| r.pointer("/result/value"))
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|t| t.as_str().map(|s| s.to_string())).collect())
                    .unwrap_or_default();
                for t in tags {
                    if undefined.contains(&t) {
                        self.undefined_tags.insert(t.clone());
                    } else {
                        self.undefined_tags.remove(&t);
                    }
                    self.known_tags.insert(t);
                }
                Vec::new()
            }
            Followup::SubtreeDone => {
                self.page_facts(result);
                self.finish_subtree(now_ms)
            }
            Followup::Values => {
                let mut cmds = Vec::new();
                if let (Some(read), Ok(r)) = (&mut self.read, result) {
                    read.values = Some(r.clone());
                    let doc_gen = read.doc_gen;
                    cmds.extend(self.font_requests(r, doc_gen, None));
                }
                cmds
            }
            Followup::FontSnapshot { doc_gen } => {
                let cost = self.fonts.snap_started.take().map_or(0, |s| now_ms.saturating_sub(s));
                self.fonts.snap_next = now_ms + 9 * cost;
                match result {
                    // A snapshot of an older document says nothing about this one.
                    Ok(r) if doc_gen == self.doc_gen => self.font_requests(r, doc_gen, None),
                    _ => Vec::new(),
                }
            }
            Followup::FontNodes { doc_gen, session, reqs } => {
                let nids: Vec<u64> = result
                    .ok()
                    .and_then(|r| r.get("nodeIds"))
                    .and_then(|n| n.as_array())
                    .map(|a| a.iter().map(|n| n.as_u64().unwrap_or(0)).collect())
                    .unwrap_or_default();
                let mut cmds = Vec::new();
                for (i, (doc, req)) in reqs.into_iter().enumerate() {
                    match nids.get(i).copied().filter(|n| *n != 0) {
                        Some(nid) => cmds.push(CdpCommand::new("CSS.getPlatformFontsForNode", json!({ "nodeId": nid }), Followup::FontsOf { doc_gen, doc, req }).on(session.as_deref())),
                        None => self.fonts.forget(&doc, &req, doc_gen),
                    }
                }
                cmds
            }
            Followup::FontsOf { doc_gen, doc, req } => {
                let Ok(r) = result else {
                    self.fonts.forget(&doc, &req, doc_gen);
                    return Vec::new();
                };
                self.update_webfonts();
                let mut packed: Vec<(String, &'static str, Vec<u8>)> = Vec::new();
                let changed = self.fonts.on_fonts(&doc, req, doc_gen, r, &mut |k, m, b| packed.push((k, m, b)));
                for (key, mime, bytes) in packed {
                    self.emit_asset(key, mime, bytes);
                }
                if changed {
                    self.dirty.other = true;
                    self.dirty.since.get_or_insert(now_ms);
                }
                Vec::new()
            }
            Followup::Scrollbar => {
                self.page_facts(result);
                Vec::new()
            }
            Followup::Metrics => {
                if let Ok(r) = result {
                    self.apply_metrics(r);
                }
                Vec::new()
            }
            Followup::ChildA { session } => match result.ok().and_then(|r| r.get("root")) {
                Some(root) => self.structure_received(Slot::ChildA(session), root, now_ms),
                // The rest of this child's read is already queued; its structure read decides.
                None => {
                    self.give_up_child(&session, now_ms);
                    Vec::new()
                }
            },
            Followup::ChildB { session } => match result.ok().and_then(|r| r.get("root")) {
                Some(_) if self.unreadable.contains(&session) => self.child_read_done(&session, None, now_ms),
                Some(root) => self.structure_received(Slot::ChildB(session), root, now_ms),
                None => self.child_read_done(&session, None, now_ms),
            },
            Followup::ChildValues { session } => {
                let Ok(r) = result else { return Vec::new() };
                self.child_values = Some(r.clone());
                let doc_gen = self.read.as_ref().map(|r| r.doc_gen).or(self.subtree.as_ref().map(|s| s.doc_gen));
                match doc_gen {
                    Some(g) if g == self.doc_gen => self.font_requests(r, g, Some(session)),
                    _ => Vec::new(),
                }
            }
            Followup::Defined => {
                let Some(mut read) = self.read.take() else {
                    return Vec::new();
                };
                let Some(mirror) = read.accepted.take() else {
                    return Vec::new();
                };
                self.undefined_tags = result
                    .ok()
                    .and_then(|r| r.pointer("/result/value"))
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|t| t.as_str().map(|s| s.to_string())).collect())
                    .unwrap_or_default();
                self.finish_read(read, mirror, now_ms)
            }
            Followup::TopLayer => {
                let Ok(r) = result else { return Vec::new() };
                let top: Vec<TopLayerState> = r
                    .get("nodeIds")
                    .and_then(|n| n.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|n| n.as_u64())
                    .filter_map(|n| self.node_ids.get(&n).and_then(|b| self.ids.get(MAIN, *b)))
                    .map(|id| TopLayerState {
                        id,
                        kind: if self.mirror.tag(id).is_some_and(|t| t.eq_ignore_ascii_case("dialog")) {
                            TopLayerKind::DialogModal
                        } else {
                            TopLayerKind::Popover
                        },
                        extra: Default::default(),
                    })
                    .collect();
                if top != self.top_layer {
                    self.top_layer = top;
                    if self.read.is_none() && self.subtree.is_none() {
                        self.dirty.other = true;
                        self.dirty.since.get_or_insert(now_ms);
                    }
                }
                Vec::new()
            }
            Followup::SheetSource { sheet } => {
                let (len, t0) = (result.ok().and_then(|r| r.get("text")).and_then(|t| t.as_str()).map_or(0, str::len), super::trace_clock());
                let cmds = self.sheet_source(sheet, result, now_ms);
                let ms = super::trace_clock() - t0;
                if ms >= 5.0 {
                    super::trace(|| json!({ "ev": "sheet", "len": len, "ms": ms.round() }));
                }
                cmds
            }
            Followup::SheetObject { sheet, index, verify } => {
                let oid = result.ok().and_then(|r| r.pointer("/object/objectId")).and_then(|o| o.as_str());
                let mut args = vec![];
                match (oid, verify) {
                    (Some(oid), Some(source)) => {
                        args.push(json!(source));
                        if let Some(i) = index {
                            args.push(json!(i));
                        }
                        let session = self.sheet_session(&sheet);
                        vec![Self::call_on(oid, VERIFY_SHEET_FN, args, Followup::SheetVerify { sheet, source }).on(session.as_deref())]
                    }
                    (Some(oid), None) => {
                        if let Some(i) = index {
                            args.push(json!(i));
                        }
                        let session = self.sheet_session(&sheet);
                        vec![Self::call_on(oid, READ_SHEET_FN, args, Followup::SheetRules { sheet }).on(session.as_deref())]
                    }
                    (None, Some(source)) => {
                        let css = absolutize_css_urls(&source, &self.sheet_base(&sheet));
                        self.sheet_text_done(&sheet, Some(css), now_ms)
                    }
                    (None, None) => self.sheet_text_done(&sheet, None, now_ms),
                }
            }
            Followup::SheetVerify { sheet, source } => {
                let value = result.ok().and_then(|r| r.pointer("/result/value")).cloned().unwrap_or(Value::Null);
                if value.get("ok").and_then(|o| o.as_bool()) == Some(false)
                    && let Some(text) = value.get("t").and_then(|t| t.as_str())
                {
                    // The CSSOM was changed before we attached (e.g. CSS-in-JS): it is the truth.
                    if let Some(s) = self.sheets.get_mut(&sheet) {
                        s.mutated = true;
                    }
                    let base = value.get("b").and_then(|b| b.as_str()).unwrap_or("").to_string();
                    return self.sheet_text_done(&sheet, Some(absolutize_css_urls(text, &base)), now_ms);
                }
                let css = absolutize_css_urls(&source, &self.sheet_base(&sheet));
                self.sheet_text_done(&sheet, Some(css), now_ms)
            }
            Followup::SheetRules { sheet } => {
                let value = result.ok().and_then(|r| r.pointer("/result/value")).cloned();
                match value.as_ref().and_then(|v| v.get("t")).and_then(|t| t.as_str()) {
                    Some(text) => {
                        let base = value.as_ref().and_then(|v| v.get("b")).and_then(|b| b.as_str()).unwrap_or("").to_string();
                        let css = absolutize_css_urls(text, &base);
                        self.sheet_text_done(&sheet, Some(css), now_ms)
                    }
                    // Cross-origin sheets hide cssRules (and cannot be scripted): source is exact.
                    // Only when the CSSOM was read because the sheet was mutated: if the source
                    // already failed (that is how we got here), the sheet is unreadable, and
                    // asking for the source again would loop forever. (stream-feel 184f1b5)
                    None if self.sheets.get(&sheet).is_some_and(|s| s.mutated) => {
                        if let Some(s) = self.sheets.get_mut(&sheet) {
                            s.mutated = false;
                        }
                        self.sheets_reading.remove(&sheet);
                        self.read_sheet(&sheet)
                    }
                    None => self.sheet_text_done(&sheet, None, now_ms),
                }
            }
            Followup::ResponseBody { url, also, mime, res_type } => {
                if let Ok(r) = result {
                    for from in also {
                        self.store_body(r, "body", from, mime.as_deref(), &res_type);
                    }
                    self.store_body(r, "body", url, mime.as_deref(), &res_type);
                }
                Vec::new()
            }
            Followup::ResourceTree { session } => {
                let Ok(r) = result else { return Vec::new() };
                let mut resources = Vec::new();
                collect_frame_resources(session.as_deref(), &r["frameTree"], &mut resources);
                // Still arriving: its bytes come with its end.
                let arriving: HashSet<&String> = self.pending_requests.values().map(|(url, ..)| url).collect();
                let doc_gen = self.doc_gen;
                resources
                    .into_iter()
                    .filter(|r| is_http(&r.url) && !is_non_asset_type(&r.kind) && !arriving.contains(&r.url))
                    .filter(|r| !self.captured.contains(&r.url) && !self.unsuccessful.contains(&r.url) && !self.lost.contains_key(&r.url))
                    // Live, a media file is never packed.
                    .filter(|r| self.unfinished.get(&r.url) != Some(&r.size) && !(self.live() && r.kind == "Media"))
                    .map(|res| {
                        let session = res.session.clone();
                        CdpCommand::new(
                            "Page.getResourceContent",
                            json!({ "frameId": res.frame, "url": res.url }),
                            Followup::ResourceContent { res, doc_gen },
                        )
                        .on(session.as_deref())
                    })
                    .collect()
            }
            Followup::ResourceContent { res, doc_gen } => {
                if self.captured.contains(&res.url) || res.size == 0 {
                    return Vec::new();
                }
                match result.ok().filter(|r| r["content"].as_str().is_some_and(|c| !c.is_empty())) {
                    Some(r) => {
                        let mime = (!res.mime.is_empty()).then_some(res.mime);
                        self.store_body(r, "content", res.url, mime.as_deref(), &res.kind);
                        Vec::new()
                    }
                    // The renderer keeps the bytes of every image it can show: this one is broken.
                    None if res.kind == "Image" && doc_gen == self.doc_gen => Vec::new(),
                    None if matches!(res.kind.as_str(), "Font" | "Media" | "Image" | "Stylesheet" | "TextTrack") => vec![Self::load_resource(res)],
                    None => {
                        self.lost.insert(res.url, "the renderer no longer holds it".into());
                        Vec::new()
                    }
                }
            }
            Followup::ResourceLoad { res } => {
                let answer = result.map(|r| r["resource"].clone()).unwrap_or(Value::Null);
                let stream = str_at(&answer, "/stream");
                if answer["success"].as_bool() != Some(true) || stream.is_empty() {
                    let why = match (answer["httpStatusCode"].as_f64(), answer["netErrorName"].as_str()) {
                        (Some(s), _) if s >= 400.0 => format!("the server now answers {s}"),
                        (_, Some(e)) => e.to_string(),
                        _ => "the browser could not load it again".into(),
                    };
                    self.lost.insert(res.url, why);
                    return Vec::new();
                }
                // An unencoded body's size is known before it is read.
                let header = |name: &str| {
                    let h = answer["headers"].as_object()?;
                    h.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).and_then(|(_, v)| v.as_str())
                };
                let len = header("content-length").and_then(|l| l.trim().parse::<u64>().ok()).filter(|_| header("content-encoding").is_none());
                let session = res.session.clone();
                if let Some(len) = len.filter(|&l| l != res.size) {
                    self.other_bytes(res, len);
                    return vec![CdpCommand::new("IO.close", json!({ "handle": stream }), Followup::Ignore).on(session.as_deref())];
                }
                vec![Self::next_chunk(res, stream, Vec::new())]
            }
            Followup::ResourceChunk { res, stream, mut bytes } => {
                let session = res.session.clone();
                let chunk = result.ok().and_then(|r| {
                    let data = r["data"].as_str()?;
                    let data = if r["base64Encoded"].as_bool() == Some(true) {
                        base64::engine::general_purpose::STANDARD.decode(data).ok()?
                    } else {
                        data.as_bytes().to_vec()
                    };
                    Some((data, r["eof"].as_bool() == Some(true)))
                });
                match chunk {
                    None => {
                        self.lost.insert(res.url, "its bytes stopped arriving".into());
                    }
                    Some((data, eof)) => {
                        bytes.extend(data);
                        let got = bytes.len() as u64;
                        if got > res.size || (eof && got != res.size) {
                            self.other_bytes(res, got);
                        } else if eof {
                            let mime = infer_mime(&res.url, (!res.mime.is_empty()).then_some(res.mime.as_str()), &bytes);
                            self.emit_asset(res.url, &mime, bytes);
                        } else {
                            return vec![Self::next_chunk(res, stream, bytes)];
                        }
                    }
                }
                vec![CdpCommand::new("IO.close", json!({ "handle": stream }), Followup::Ignore).on(session.as_deref())]
            }
            Followup::Pointer { t, k, x, y } => {
                self.hover_probe = self.hover_probe.saturating_sub(1);
                let id = self.hit(result);
                let mut cmds = self.pointer_on(t, k, x, y, id, false);
                cmds.extend(self.probe_hover(t));
                cmds
            }
            Followup::Hover { t } => {
                self.hover_probe = self.hover_probe.saturating_sub(1);
                let hover = self.hit(result).map(|id| self.mirror.element_chain(id)).unwrap_or_default();
                // A failed hit test says nothing about the hover.
                if result.is_ok() && hover != self.hover {
                    let ((x, y), epoch) = (self.last_ptr, self.epoch);
                    self.push(
                        t,
                        EventPayload::Ptr(PtrEvent {
                            epoch,
                            k: PtrKind::Move,
                            x,
                            y,
                            id: None,
                            sel: None,
                            label: None,
                            hover: Some(hover),
                            focus: None,
                            tx: None,
                            ty: None,
                            loc: None,
                            fv: None,
                            extra: Default::default(),
                        }),
                    );
                }
                self.probe_hover(t)
            }
            Followup::PointerBox { t, mut event, center } => {
                if center && let Some((cx, cy)) = result.ok().and_then(box_center) {
                    event.x = cx;
                    event.y = cy;
                }
                if let Some((tx, ty)) = result.ok().and_then(|r| box_fraction(r, event.x, event.y)) {
                    event.tx = Some(tx);
                    event.ty = Some(ty);
                }
                match event.id.filter(|_| event.k == PtrKind::Click) {
                    Some(id) => vec![CdpCommand::new(
                        "Accessibility.getPartialAXTree",
                        json!({ "backendNodeId": self.page_backend(id), "fetchRelatives": true }),
                        Followup::PointerAx { t, event },
                    )],
                    None => {
                        self.push(t, EventPayload::Ptr(*event));
                        Vec::new()
                    }
                }
            }
            Followup::PointerAx { t, mut event } => {
                if let Some(id) = event.id {
                    event.loc = Some(self.locator(id, result.ok()));
                }
                self.push(t, EventPayload::Ptr(*event));
                Vec::new()
            }
            Followup::Take { t, purpose } => {
                match result.ok().and_then(|r| r.pointer("/result/objectId")).and_then(|o| o.as_str()) {
                    // Focus: first whether it shows a focus ring (`:focus-visible`, read by the
                    // engine with the isolated world's native matcher).
                    // Media: the playback state first (closest to the event), then the node.
                    Some(oid) if let Purpose::Media { k } = purpose => vec![Self::call_on(
                        oid,
                        READ_MEDIA_FN,
                        Vec::new(),
                        Followup::MediaEventState { t, k, object: oid.to_string() },
                    )],
                    Some(oid) if purpose == (Purpose::Focus { fv: None }) => vec![Self::call_on(
                        oid,
                        "function(){try{return this.matches(':focus-visible')}catch(e){return false}}",
                        Vec::new(),
                        Followup::FocusVisible { t, object: oid.to_string() },
                    )],
                    Some(oid) => vec![CdpCommand::new(
                        "DOM.describeNode",
                        json!({ "objectId": oid }),
                        Followup::Node { t, purpose },
                    )],
                    None => {
                        if let Purpose::Mark { name, label, sel, data } = purpose {
                            self.record_mark(t, name, label, sel, None, data);
                        }
                        Vec::new()
                    }
                }
            }
            Followup::MarkQuery { t, mark } => match result.ok().and_then(|r| r.get("nodeId")).and_then(|n| n.as_u64()).filter(|n| *n != 0) {
                Some(n) => vec![CdpCommand::new("DOM.describeNode", json!({ "nodeId": n }), Followup::MarkNode { t, mark })],
                // No match (or an invalid selector): the marker has no target.
                None => self.mark_on(t, mark, None),
            },
            Followup::MarkNode { t, mark } => {
                let id = result.ok().and_then(|r| r.pointer("/node/backendNodeId")).and_then(|b| b.as_u64()).and_then(|b| self.ids.get(MAIN, b));
                self.mark_on(t, mark, id)
            }
            Followup::MediaEventState { t, k, object } => {
                let Some(state) = result.ok().and_then(|r| r.pointer("/result/value")).cloned() else {
                    return Vec::new();
                };
                vec![CdpCommand::new(
                    "DOM.describeNode",
                    json!({ "objectId": object }),
                    Followup::MediaNode { t, k, state },
                )]
            }
            Followup::MediaNode { t, k, state } => {
                if let Some(b) = result.ok().and_then(|r| r.pointer("/node/backendNodeId")).and_then(|n| n.as_u64()) {
                    match self.ids.get(MAIN, b) {
                        Some(id) => self.media_sampled(id, t, k, &state),
                        None => self.defer(b, DeferredMsg::Response(Followup::MediaNode { t, k, state }, result.cloned().unwrap_or_default(), now_ms)),
                    }
                }
                Vec::new()
            }
            Followup::MediaObject { id, t } => match result.ok().and_then(|r| r.pointer("/object/objectId")).and_then(|o| o.as_str()) {
                Some(oid) => vec![Self::call_on(oid, READ_MEDIA_FN, Vec::new(), Followup::MediaRead { id, t, k: MediaKind::Time })],
                None => Vec::new(),
            },
            Followup::MediaRead { id, t, k } => {
                if let Some(state) = result.ok().and_then(|r| r.pointer("/result/value")).cloned() {
                    self.media_sampled(id, t, k, &state);
                }
                Vec::new()
            }
            Followup::FocusVisible { t, object } => {
                let fv = result.ok().and_then(|r| r.pointer("/result/value")).and_then(|v| v.as_bool()).unwrap_or(false);
                vec![CdpCommand::new(
                    "DOM.describeNode",
                    json!({ "objectId": object }),
                    Followup::Node { t, purpose: Purpose::Focus { fv: Some(fv) } },
                )]
            }
            Followup::Node { t, purpose } => {
                let backend = result.ok().and_then(|r| r.pointer("/node/backendNodeId")).and_then(|n| n.as_u64());
                let id = backend.and_then(|b| self.ids.get(MAIN, b));
                if let Some(b) = backend.filter(|_| id.is_none() && !matches!(purpose, Purpose::Ptr { .. })) {
                    // A pointer target must be in the state; anything else waits for its node.
                    self.defer(b, DeferredMsg::Response(Followup::Node { t, purpose }, result.cloned().unwrap_or_default(), now_ms));
                    return Vec::new();
                }
                match purpose {
                    Purpose::Mark { name, label, sel, data } => {
                        self.record_mark(t, name, label, sel, id, data);
                        Vec::new()
                    }
                    Purpose::Ptr { k, x, y, kb } => {
                        // Still in the state, or in the state shown at `t` (removed by a
                        // re-render the click itself caused).
                        let id = id.filter(|id| self.mirror.node(*id).is_some());
                        self.pointer_on(t, k, x, y, id, kb)
                    }
                    _ if id.is_none() => Vec::new(),
                    // Media events resolve through MediaEventState / MediaNode instead.
                    Purpose::Media { .. } => Vec::new(),
                    Purpose::Values => {
                        self.dirty.values.extend(id);
                        self.dirty.since.get_or_insert(t);
                        Vec::new()
                    }
                    Purpose::Focus { fv } => {
                        self.focus = id;
                        self.focus_visible = fv.filter(|v| *v);
                        self.emit_focus(t);
                        Vec::new()
                    }
                    Purpose::SelAnchor { ao, fo, focus_handle } => self.take(
                        focus_handle,
                        t,
                        Purpose::SelFocus { anchor: id.unwrap_or(0), ao, fo },
                    ),
                    Purpose::SelFocus { anchor, ao, fo } => {
                        let epoch = self.epoch;
                        self.push(
                            t,
                            EventPayload::Sel(SelEvent { epoch, a_id: anchor, a_off: ao, f_id: id.unwrap_or(0), f_off: fo, extra: Default::default() }),
                        );
                        Vec::new()
                    }
                }
            }
            Followup::Tile(f) => match self.tiles.as_mut() {
                Some(tc) => {
                    let more = tc.on_response(f, result.ok(), now_ms);
                    let cmds = self.tile_commands(more);
                    self.drain_tiles();
                    cmds
                }
                None => Vec::new(),
            },
            Followup::CanvasObject { id } => {
                match result.ok().and_then(|r| r.pointer("/object/objectId")).and_then(|o| o.as_str()) {
                    Some(oid) => vec![Self::call_on(oid, READ_CANVAS_FN, Vec::new(), Followup::CanvasData { id })],
                    None => {
                        self.canvas_inflight = self.canvas_inflight.saturating_sub(1);
                        Vec::new()
                    }
                }
            }
            Followup::CanvasData { id } => {
                self.canvas_inflight = self.canvas_inflight.saturating_sub(1);
                let Some(v) = result.ok().and_then(|r| r.pointer("/result/value")).cloned() else {
                    return Vec::new();
                };
                let Some((mime, bytes)) = v.get("d").and_then(|d| d.as_str()).and_then(decode_data_url) else {
                    return Vec::new();
                };
                let hash = hex::encode(&Sha256::digest(&bytes)[..8]);
                if self.canvas_hash.get(&id) == Some(&hash) || !self.mirror.nodes.contains_key(&id) {
                    return Vec::new();
                }
                self.canvas_hash.insert(id, hash.clone());
                let key = format!("canvas:{hash}");
                self.emit_asset(key.clone(), &mime, bytes);
                let w = v.get("w").and_then(|w| w.as_u64()).unwrap_or(0) as u32;
                let h = v.get("h").and_then(|h| h.as_u64()).unwrap_or(0) as u32;
                self.canvas_latest.insert(id, (key.clone(), w, h));
                let t = self.stamp(now_ms);
                let epoch = self.epoch;
                self.push(t, EventPayload::Can(domcast_format::CanEvent { epoch, id, asset: key, w, h, extra: Default::default() }));
                Vec::new()
            }
        }
    }

    /// A structure read of `slot` arrived: complete it chunk by chunk, then hand it on.
    fn structure_received(&mut self, slot: Slot, root: &Value, now_ms: u64) -> Vec<CdpCommand> {
        let mut pushes = Vec::new();
        if slot == Slot::PageA && std::mem::take(&mut self.ids_from_read) {
            // `getDocument` re-binds node ids (monotonic, so ids of events still in flight stay
            // valid next to the new ones); the previous read's ids are kept one more read.
            let mut ids = HashMap::new();
            let mut cut = Vec::new();
            walk_pushed(root, &mut |n, b| {
                ids.insert(n, b);
            }, &mut |n| cut.push(n));
            self.prev_node_ids = std::mem::replace(&mut self.node_ids, ids);
            // Deeper than the depth bound: have the agent push those too (it only reports
            // changes in nodes it has pushed).
            pushes = cut.into_iter().map(Self::push_children).collect();
        }
        let frame = slot.session().and_then(|s| self.child_sessions.get(s)).cloned();
        let ids = &mut self.ids;
        let f = frame.as_deref().unwrap_or(MAIN);
        let mut mirror = Mirror::from_document(root, &mut |b| ids.node(f, b));
        pushes.extend(self.ids_assigned());
        let truncated = std::mem::take(&mut mirror.truncated);
        if truncated.is_empty() {
            pushes.extend(self.structure_done(slot, mirror, now_ms));
            return pushes;
        }
        pushes.extend(self.expand_cmds(&slot, &truncated));
        self.building = Some((slot, mirror, truncated.len()));
        pushes
    }

    fn expand_cmds(&self, slot: &Slot, ids: &[u32]) -> Vec<CdpCommand> {
        ids.iter()
            .map(|id| {
                let raw = self.ids.backend(*id).map_or(0, |(_, r)| r);
                CdpCommand::new(
                    "DOM.describeNode",
                    json!({ "backendNodeId": raw, "depth": READ_DEPTH, "pierce": true }),
                    Followup::Expand { slot: slot.clone() },
                )
                .on(slot.session())
                .pipelined()
            })
            .collect()
    }

    fn expand_received(&mut self, slot: Slot, result: Option<&Value>, now_ms: u64) -> Vec<CdpCommand> {
        let frame = slot.session().and_then(|s| self.child_sessions.get(s)).cloned();
        let Some((_, mirror, pending)) = self.building.as_mut() else {
            return Vec::new();
        };
        match result.and_then(|r| r.get("node")) {
            Some(node) => {
                let (ids, f) = (&mut self.ids, frame.as_deref().unwrap_or(MAIN));
                mirror.graft(node, &mut |b| ids.node(f, b));
            }
            // The node went away mid-read: the structure is not settled.
            None => mirror.hash ^= 0x5eed,
        }
        *pending -= 1;
        let more = std::mem::take(&mut mirror.truncated);
        *pending += more.len();
        let done = *pending == 0;
        let mut cmds = self.expand_cmds(&slot, &more);
        cmds.extend(self.ids_assigned());
        if done
            && let Some((slot, mirror, _)) = self.building.take()
        {
            cmds.extend(self.structure_done(slot, mirror, now_ms));
        }
        cmds
    }

    /// A complete structure read of `slot`.
    fn structure_done(&mut self, slot: Slot, mirror: Mirror, now_ms: u64) -> Vec<CdpCommand> {
        match slot {
            Slot::PageA => self.page_structure_done(mirror, now_ms),
            Slot::ChildA(_) => {
                self.child_first_hash = Some(mirror.hash);
                Vec::new()
            }
            Slot::ChildB(session) => self.child_structure_b(session, mirror, now_ms),
            Slot::Tree(root) => {
                if let Some(read) = self.subtree.as_mut() {
                    read.parts.push((root, mirror));
                }
                Vec::new()
            }
        }
    }

    fn page_structure_done(&mut self, mirror: Mirror, now_ms: u64) -> Vec<CdpCommand> {
        let Some(read) = self.read.take() else {
            return Vec::new();
        };
        let child_queue: Vec<String> = self.child_sessions.keys().filter(|s| !self.unreadable.contains(*s)).cloned().collect();
        let cmds = self.children_read_cmds(&child_queue);
        self.read = Some(ReadInFlight { accepted: Some(mirror), child_queue, ..read });
        if cmds.is_empty() { self.children_done(now_ms) } else { cmds }
    }

    fn child_structure_b(&mut self, session: String, mut mirror: Mirror, now_ms: u64) -> Vec<CdpCommand> {
        let frame = self.child_sessions.get(&session).cloned().unwrap_or_default();
        // A child document reports its own frame id on its owner-side nodes; it must not nest
        // itself.
        mirror.unlink_frame(&frame);
        if self.child_first_hash != Some(mirror.hash) && self.child_attempt == 0 {
            // The frame changed while it was read: read it again.
            self.child_attempt = 1;
            self.stats.retries += 1;
            return Self::child_read_cmds(&session);
        }
        let values = self.child_values.take();
        self.child_read_done(&session, Some((frame, mirror, values)), now_ms)
    }

    /// A read on child `session` failed: the frame is gone or unreadable. It is not read again
    /// (nothing retries in a loop) and shows as unavailable until the session attaches again.
    fn give_up_child(&mut self, session: &str, now_ms: u64) {
        if !self.unreadable.insert(session.to_string()) {
            return;
        }
        self.stats.unreadable_frames += 1;
        self.dirty.children.remove(session);
        if let Some(frame) = self.child_sessions.get(session).cloned() {
            if let Some(old) = self.child_frames.remove(&frame) {
                for id in old.nodes.keys() {
                    self.forget_values(*id);
                }
            }
            if let Some(owner) = self.frame_owner(&frame) {
                self.dirty.reserialize.insert(owner);
                self.dirty.since.get_or_insert(now_ms);
            }
        }
    }

    /// One child frame read finished (`None`: failed). The others' commands are already queued
    /// behind it; the last one done continues the read.
    fn child_read_done(&mut self, session: &str, state: Option<(String, Mirror, Option<Value>)>, now_ms: u64) -> Vec<CdpCommand> {
        self.child_attempt = 0;
        self.child_first_hash = None;
        self.child_values = None;
        if state.is_none() {
            self.give_up_child(session, now_ms);
        }
        if self.read.is_some() {
            if let Some(read) = self.read.as_mut() {
                if let Some((frame, m, v)) = state {
                    read.children.insert(frame, (m, v));
                }
                read.child_queue.retain(|s| s != session);
                if !read.child_queue.is_empty() {
                    return Vec::new();
                }
            }
            return self.children_done(now_ms);
        }
        let Some(read) = self.subtree.as_mut() else {
            return Vec::new();
        };
        if let Some((frame, m, v)) = state {
            read.children.insert(frame, (m, v));
        }
        read.child_queue.retain(|s| s != session);
        Vec::new()
    }

    /// Reads of all these child frames, sent at once: each frame is its own renderer (or at least
    /// its own CDP session), so they answer side by side, and the read costs its slowest frame
    /// instead of the sum. The answers are handled in this order, each with its follow-ups first,
    /// so one frame's state (`child_*`) is settled before the next one's and ids are given in the
    /// same order as one frame at a time.
    fn children_read_cmds(&mut self, sessions: &[String]) -> Vec<CdpCommand> {
        self.child_attempt = 0;
        self.child_first_hash = None;
        self.child_values = None;
        sessions.iter().flat_map(|s| Self::child_read_cmds(s)).collect()
    }

    fn child_read_cmds(session: &str) -> Vec<CdpCommand> {
        let cmds = vec![
            CdpCommand::new("DOM.getDocument", json!({ "depth": READ_DEPTH, "pierce": true }), Followup::ChildA { session: session.to_string() })
                .on(Some(session)),
            CdpCommand::new(
                "DOMSnapshot.captureSnapshot",
                json!({ "computedStyles": SNAPSHOT_STYLES, "includeDOMRects": true }),
                Followup::ChildValues { session: session.to_string() },
            )
            .on(Some(session)),
            CdpCommand::new("DOM.getDocument", json!({ "depth": READ_DEPTH, "pierce": true }), Followup::ChildB { session: session.to_string() })
                .on(Some(session)),
        ];
        cmds.into_iter().map(CdpCommand::pipelined).collect()
    }

    /// Every child frame is read: continues with the `:defined` query.
    fn children_done(&mut self, now_ms: u64) -> Vec<CdpCommand> {
        let Some(read) = self.read.as_mut() else {
            return Vec::new();
        };
        let tags = read.accepted.as_ref().map(|m| m.custom_tags()).unwrap_or_default();
        if tags.is_empty() {
            self.undefined_tags.clear();
            let mut read = self.read.take().expect("read in flight");
            let mirror = read.accepted.take().expect("accepted page state");
            return self.finish_read(read, mirror, now_ms);
        }
        vec![Self::defined_cmd(&tags, Followup::Defined)]
    }

    /// Which of `tags` are not defined in the page's own registry (main world: `customElements`
    /// is per world). Returns names only; no page state is touched.
    fn defined_cmd(tags: &[String], followup: Followup) -> CdpCommand {
        let tags_js = serde_json::to_string(tags).unwrap_or_else(|_| "[]".into());
        CdpCommand::new(
            "Runtime.evaluate",
            json!({
                "expression": format!("(t => typeof customElements === 'undefined' ? [] : t.filter(n => !customElements.get(n)))({tags_js})"),
                "returnByValue": true,
            }),
            followup,
        )
    }

    /// A child target attached (auto-attach, flattened). Iframes get the same capture setup as
    /// the page; every target is resumed (`waitForDebuggerOnStart` paused it).
    fn on_attached(&mut self, p: &Value, now_ms: u64) -> Vec<CdpCommand> {
        let session = str_at(p, "/sessionId");
        if session.is_empty() {
            return Vec::new();
        }
        let s = Some(session.as_str());
        let mut cmds = Vec::new();
        if str_at(p, "/targetInfo/type") == "iframe" {
            self.child_sessions.insert(session.clone(), str_at(p, "/targetInfo/targetId"));
            // It may have loaded before we attached to it.
            self.sweep.insert(Some(session.clone()));
            // A (re)attach is a fresh chance to read it.
            self.unreadable.remove(&session);
            self.dirty.children.insert(session.clone());
            self.dirty.since.get_or_insert(now_ms);
            cmds.extend([
                CdpCommand::new("Page.enable", json!({}), Followup::Ignore).on(s),
                CdpCommand::new("Network.enable", json!({ "maxResourceBufferSize": 50 * 1024 * 1024 }), Followup::Ignore).on(s),
                CdpCommand::new("DOM.enable", json!({ "includeWhitespace": "all" }), Followup::Ignore).on(s),
                CdpCommand::new("CSS.enable", json!({}), Followup::Ignore).on(s),
                CdpCommand::new("Target.setAutoAttach", auto_attach_params(), Followup::Ignore).on(s),
            ]);
        }
        cmds.push(CdpCommand::new("Runtime.runIfWaitingForDebugger", json!({}), Followup::Ignore).on(s));
        cmds
    }

    fn on_detached(&mut self, p: &Value, now_ms: u64) -> Vec<CdpCommand> {
        let session = str_at(p, "/sessionId");
        self.loading_frames.retain(|f| !f.starts_with(&format!("{session}|")));
        self.unreadable.remove(&session);
        self.sweep.remove(&Some(session));
        if let Some(frame) = self.child_sessions.remove(&str_at(p, "/sessionId")) {
            self.fonts.forget_frame(&frame);
            if let Some(old) = self.child_frames.remove(&frame) {
                for id in old.nodes.keys() {
                    self.forget_values(*id);
                }
            }
            if let Some(owner) = self.frame_owner(&frame) {
                self.dirty.reserialize.insert(owner);
                self.dirty.since.get_or_insert(now_ms);
            }
        }
        Vec::new()
    }

    /// Events of an attached child session: structure changes trigger a read; stylesheets and
    /// network bytes are captured like the page's.
    fn handle_child_event(&mut self, session: &str, method: &str, p: &Value, now_ms: u64) -> Vec<CdpCommand> {
        let Some(frame) = self.child_sessions.get(session).cloned() else {
            // Not an iframe we record (e.g. a worker): attach handling only.
            return match method {
                "Target.attachedToTarget" => self.on_attached(p, now_ms),
                _ => Vec::new(),
            };
        };
        match method {
            "Target.attachedToTarget" => self.on_attached(p, now_ms),
            "Target.detachedFromTarget" => self.on_detached(p, now_ms),
            // The frame is re-read as a whole (it has its own document and node ids).
            m if m.starts_with("DOM.") && m != "DOM.setChildNodes" && !self.unreadable.contains(session) => {
                self.dirty.children.insert(session.to_string());
                self.dirty.since.get_or_insert(now_ms);
                Vec::new()
            }
            "CSS.styleSheetAdded" => {
                let h = p.get("header").cloned().unwrap_or(Value::Null);
                if h.get("origin").and_then(|o| o.as_str()) != Some("regular") {
                    return Vec::new();
                }
                let sid = str_at(&h, "/styleSheetId");
                let owner = h.get("ownerNode").and_then(|o| o.as_u64()).map(|r| (frame.clone(), r));
                let constructed = h.get("isConstructed").and_then(|b| b.as_bool()).unwrap_or(false);
                let disabled = h.get("disabled").and_then(|b| b.as_bool()).unwrap_or(false);
                self.ensure_sheet(&sid, owner, constructed, &str_at(&h, "/sourceURL"), disabled);
                if let Some(sheet) = self.sheets.get_mut(&sid) {
                    sheet.session = Some(session.to_string());
                }
                self.read_sheet(&sid)
            }
            "CSS.styleSheetChanged" | "CSS.styleSheetRemoved" => self.handle_event_from(None, method, p, now_ms),
            "Page.frameStartedLoading" => {
                self.loading_frames.insert(format!("{session}|{}", str_at(p, "/frameId")));
                Vec::new()
            }
            "Page.frameStoppedLoading" => {
                self.loading_frames.remove(&format!("{session}|{}", str_at(p, "/frameId")));
                Vec::new()
            }
            "Network.responseReceived" => {
                let req = format!("{session}|{}", str_at(p, "/requestId"));
                let url = str_at(p, "/response/url");
                self.note_status(&url, p);
                if is_http(&url) && is_success(p) {
                    let mime = p.pointer("/response/mimeType").and_then(|v| v.as_str()).map(|s| s.to_string());
                    self.pending_requests.insert(req, (url, mime, str_at(p, "/type")));
                }
                Vec::new()
            }
            "Network.requestWillBeSent" => {
                self.note_redirect(format!("{session}|"), p);
                self.requested.insert(format!("{session}|{}", str_at(p, "/requestId")));
                Vec::new()
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                let raw_req = str_at(p, "/requestId");
                self.note_finished(Some(session), &raw_req, method);
                let also = self.redirected_from.remove(&format!("{session}|{raw_req}")).unwrap_or_default();
                match self.pending_requests.remove(&format!("{session}|{raw_req}")) {
                    Some((url, mime, res_type)) if method == "Network.loadingFinished" && !is_non_asset_type(&res_type) => {
                        vec![CdpCommand::new(
                            "Network.getResponseBody",
                            json!({ "requestId": raw_req }),
                            Followup::ResponseBody { url, also, mime, res_type },
                        )
                        .on(Some(session))]
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn finish_read(&mut self, read: ReadInFlight, mirror: Mirror, now_ms: u64) -> Vec<CdpCommand> {
        let cost = now_ms.saturating_sub(read.started);
        self.stats.reads += 1;
        self.stats.full_reads += 1;
        self.stats.full_ms += cost;
        self.stats.total_ms += cost;
        self.stats.max_ms = self.stats.max_ms.max(cost);
        self.stats.last_ms = cost;
        self.last_full_end = now_ms;
        self.last_full_ms = cost;
        self.drift_check = read.heartbeat && self.shown_current();
        let mut child_values = Vec::new();
        self.child_frames.clear();
        for (frame, (m, v)) in read.children {
            if let Some(v) = v {
                child_values.push((frame.clone(), v));
            }
            self.child_frames.insert(frame, m);
        }
        self.sink.on_read_result(read.index, false);
        self.flush_held_until(read.started.min(self.read_scroll_t.unwrap_or(u64::MAX)));
        self.accepting_gen = read.doc_gen;
        let (index, nodes) = (read.index, self.mirror.nodes.len());
        self.held_kf = None;
        let cmds = self.accept_state(mirror, read.values, child_values, read.started);
        if self.awaiting_ready && self.painted && read.doc_gen == self.doc_gen {
            self.held_kf = Some((read.index, read.started, read.doc_gen));
        }
        super::trace(|| json!({ "ev": "fr", "i": index, "cost": cost, "nodes": self.stats.last_nodes, "prev_nodes": nodes, "kfs": self.stats.keyframes, "awaiting": self.awaiting_ready, "gen": self.doc_gen, "accepting": self.accepting_gen }));
        self.flush_held();
        self.sink.on_read_result(read.index, true);
        cmds
    }

    /// A pointer event on target `id`, then its box (offsets; the centre when `kb`) and, for
    /// clicks, its accessibility locator.
    fn pointer_on(&mut self, t: u64, k: PtrKind, x: f64, y: f64, id: Option<u32>, kb: bool) -> Vec<CdpCommand> {
        let detailed = matches!(k, PtrKind::Click | PtrKind::Down);
        let event = PtrEvent {
            epoch: self.epoch,
            k,
            x,
            y,
            id,
            sel: id.filter(|_| detailed).and_then(|id| self.mirror.selector_for(id)),
            label: id.filter(|_| detailed).and_then(|id| self.mirror.label_for(id)),
            hover: id.map(|id| self.mirror.element_chain(id)),
            focus: self.focus,
            tx: None,
            ty: None,
            loc: None,
            fv: self.focus_visible,
            extra: Default::default(),
        };
        match id {
            // The target's box gives the element-relative offset (tx/ty).
            Some(id) => vec![CdpCommand::new(
                "DOM.getBoxModel",
                json!({ "backendNodeId": self.page_backend(id) }),
                Followup::PointerBox { t, event: Box::new(event), center: kb },
            )],
            None => {
                self.push(t, EventPayload::Ptr(event));
                Vec::new()
            }
        }
    }

    /// Semantic locator for an action target: role and accessible name from the engine's
    /// accessibility tree (nearest meaningful node walking up from the hit node), plus test id,
    /// label, text and a short CSS path from the state tree.
    fn locator(&self, id: u32, ax: Option<&Value>) -> Locator {
        let nodes: Vec<Value> = ax
            .and_then(|r| r.get("nodes"))
            .and_then(|n| n.as_array())
            .cloned()
            .unwrap_or_default();
        let by_id: HashMap<&str, &Value> = nodes
            .iter()
            .filter_map(|n| Some((n.get("nodeId")?.as_str()?, n)))
            .collect();
        let generic = |n: &Value| {
            n.get("ignored").and_then(|b| b.as_bool()).unwrap_or(false)
                || matches!(
                    n.pointer("/role/value").and_then(|v| v.as_str()).unwrap_or(""),
                    "" | "generic" | "none" | "StaticText" | "InlineTextBox" | "LineBreak"
                )
        };
        let mut cur = nodes
            .iter()
            .find(|n| n.get("backendDOMNodeId").and_then(|b| b.as_u64()) == Some(u64::from(id)));
        let mut hops = 0;
        while let Some(n) = cur
            && generic(n)
            && hops < 8
        {
            cur = n.get("parentId").and_then(|p| p.as_str()).and_then(|p| by_id.get(p).copied());
            hops += 1;
        }
        // A target already gone from the page (its click re-rendered it) has no AX node: its
        // role and name come from the recorded element (implicit ARIA role, name sources).
        let role = cur
            .and_then(|n| n.pointer("/role/value"))
            .and_then(|v| v.as_str())
            .map(|r| r.to_string())
            .unwrap_or_else(|| self.implicit_role(id).unwrap_or("generic").to_string());
        let name = match cur {
            Some(n) => n.pointer("/name/value").and_then(|v| v.as_str()).unwrap_or("").trim().to_string(),
            None if self.implicit_role(id).is_some() => self.mirror.label_for(id).unwrap_or_default(),
            None => String::new(),
        };
        let target = cur
            .and_then(|n| n.get("backendDOMNodeId"))
            .and_then(|b| b.as_u64())
            .and_then(|b| self.ids.get(MAIN, b))
            .filter(|b| self.mirror.nodes.contains_key(b))
            .unwrap_or(id);
        let attr = |k: &str| self.mirror.attr(target, k).map(|s| s.to_string()).filter(|s| !s.is_empty());
        let text = self.mirror.label_for(target).filter(|t| *t != name);
        Locator {
            role,
            name,
            label: attr("aria-label").or_else(|| attr("placeholder")),
            text,
            test_id: attr("data-testid").or_else(|| attr("data-test-id")).or_else(|| attr("data-test")),
            css: self.mirror.selector_for(target).unwrap_or_default(),
            extra: Default::default(),
        }
    }

    /// HTML-AAM implicit role of an element (explicit `role` first), for common controls.
    fn implicit_role(&self, id: u32) -> Option<&'static str> {
        if let Some(r) = self.mirror.attr(id, "role").and_then(|r| r.split_whitespace().next()) {
            return ROLES.iter().find(|k| k.eq_ignore_ascii_case(r)).copied();
        }
        let tag = self.mirror.tag(id)?.to_ascii_lowercase();
        let ty = self.mirror.attr(id, "type").unwrap_or("text").to_ascii_lowercase();
        Some(match tag.as_str() {
            "button" | "summary" => "button",
            "a" | "area" if self.mirror.attr(id, "href").is_some() => "link",
            "input" => match ty.as_str() {
                "button" | "submit" | "reset" | "image" => "button",
                "checkbox" => "checkbox",
                "radio" => "radio",
                "range" => "slider",
                "number" => "spinbutton",
                "search" => "searchbox",
                "hidden" => return None,
                _ => "textbox",
            },
            "textarea" => "textbox",
            "select" => "combobox",
            "option" => "option",
            "img" => "img",
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => "heading",
            "li" => "listitem",
            "ul" | "ol" => "list",
            "nav" => "navigation",
            "dialog" => "dialog",
            _ => return None,
        })
    }

    fn abort_read(&mut self, now_ms: u64) {
        super::trace(|| json!({ "ev": "abort", "i": self.read.as_ref().map(|r| r.index) }));
        self.read = None;
        self.building = None;
        self.flush_held();
        self.trigger(now_ms);
    }

    fn apply_metrics(&mut self, r: &Value) {
        let vv = r.get("cssVisualViewport").cloned().unwrap_or(Value::Null);
        self.win_scroll = (
            vv.get("pageX").and_then(|v| v.as_f64()).unwrap_or(0.0),
            vv.get("pageY").and_then(|v| v.as_f64()).unwrap_or(0.0),
        );
        let lv = r.get("cssLayoutViewport").cloned().unwrap_or(Value::Null);
        let w = lv.get("clientWidth").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let h = lv.get("clientHeight").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let css_w = r.pointer("/cssContentSize/width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let dev_w = r.pointer("/contentSize/width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let dpr = if css_w > 0.0 && dev_w > 0.0 { dev_w / css_w } else { self.opts.dpr };
        if w > 0.0 && h > 0.0 {
            self.measured_vp = Some(Viewport { w: w.round() as u32, h: h.round() as u32, dpr, extra: Default::default() });
        }
    }

    /// Live values from `DOMSnapshot.captureSnapshot`, keyed by `backendNodeId`.
    fn parse_values(&self, mirror: &Mirror, r: &Value, map: &dyn Fn(u64) -> Option<u32>) -> Values {
        let strings: Vec<&str> = r
            .get("strings")
            .and_then(|s| s.as_array())
            .map(|a| a.iter().map(|s| s.as_str().unwrap_or("")).collect())
            .unwrap_or_default();
        let s = |i: &Value| i.as_u64().and_then(|i| strings.get(i as usize)).copied().unwrap_or("");
        // Facts of every snapshot document first (the page and its same-process frames)...
        let mut texts: Vec<(u32, String)> = Vec::new();
        let mut checked: HashSet<u32> = HashSet::new();
        let mut selected: HashSet<u32> = HashSet::new();
        let mut sources: Vec<(u32, String)> = Vec::new();
        let mut scrolls: Vec<(u32, f64, f64)> = Vec::new();
        let mut sizes: Vec<(u32, f64, f64)> = Vec::new();
        for doc in r.get("documents").and_then(|d| d.as_array()).into_iter().flatten() {
            let nodes = &doc["nodes"];
            let backends: Vec<u64> = nodes
                .get("backendNodeId")
                .and_then(|b| b.as_array())
                .map(|a| a.iter().map(|b| b.as_u64().unwrap_or(0)).collect())
                .unwrap_or_default();
            let id_of = |idx: &Value| {
                idx.as_u64()
                    .and_then(|i| backends.get(i as usize).copied())
                    .and_then(map)
                    .filter(|b| mirror.nodes.contains_key(b))
            };
            let rare_strings = |key: &str| -> Vec<(u32, String)> {
                let idx = nodes.pointer(&format!("/{key}/index")).and_then(|i| i.as_array());
                let val = nodes.pointer(&format!("/{key}/value")).and_then(|v| v.as_array());
                match (idx, val) {
                    (Some(idx), Some(val)) => idx.iter().zip(val).filter_map(|(i, v)| Some((id_of(i)?, s(v).to_string()))).collect(),
                    _ => Vec::new(),
                }
            };
            let rare_bool = |key: &str| -> Vec<u32> {
                nodes
                    .pointer(&format!("/{key}/index"))
                    .and_then(|i| i.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(id_of)
                    .collect()
            };
            texts.extend(rare_strings("inputValue"));
            texts.extend(rare_strings("textValue"));
            checked.extend(rare_bool("inputChecked"));
            selected.extend(rare_bool("optionSelected"));
            sources.extend(rare_strings("currentSourceURL"));
            // Scroll offsets of every scrolling box: layout.scrollRects = [left, top, w, h].
            let layout = &doc["layout"];
            if let (Some(node_index), Some(rects)) = (
                layout.get("nodeIndex").and_then(|n| n.as_array()),
                layout.get("scrollRects").and_then(|r| r.as_array()),
            ) {
                for (ni, rect) in node_index.iter().zip(rects) {
                    let Some(rect) = rect.as_array() else { continue };
                    let x = rect.first().and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let y = rect.get(1).and_then(|v| v.as_f64()).unwrap_or(0.0);
                    if (x != 0.0 || y != 0.0)
                        && let Some(id) = id_of(ni)
                    {
                        scrolls.push((id, x, y));
                    }
                }
            }
            // Box sizes of `content-visibility: auto` elements: layout.styles[i] = [content-visibility]
            // (the one computed style requested), layout.bounds[i] = [x, y, w, h].
            if let (Some(node_index), Some(styles), Some(bounds)) = (
                layout.get("nodeIndex").and_then(|n| n.as_array()),
                layout.get("styles").and_then(|r| r.as_array()),
                layout.get("bounds").and_then(|r| r.as_array()),
            ) {
                for ((ni, style), b) in node_index.iter().zip(styles).zip(bounds) {
                    if style.get(0).map(&s) != Some("auto") {
                        continue;
                    }
                    let (Some(id), Some(b)) = (id_of(ni), b.as_array()) else { continue };
                    let px = |i: usize| (b.get(i).and_then(|v| v.as_f64()).unwrap_or(0.0) * 100.0).round() / 100.0;
                    sizes.push((id, px(2), px(3)));
                }
            }
        }
        // ...then the state derived once (a frame's facts never overwrite another's).
        let mut out = Values::default();
        for (id, val) in texts {
            let ty = mirror.attr(id, "type").unwrap_or("").to_ascii_lowercase();
            if matches!(ty.as_str(), "checkbox" | "radio" | "hidden") {
                continue;
            }
            let val = if is_sensitive_field(mirror, id) { mask(&val).to_string() } else { val };
            out.inputs.insert(id, InputState { id, val: Some(val), chk: None, sel: None, extra: Default::default() });
        }
        for id in mirror.elements_by_tag("input") {
            let ty = mirror.attr(id, "type").unwrap_or("").to_ascii_lowercase();
            if matches!(ty.as_str(), "checkbox" | "radio") {
                out.inputs.insert(id, InputState { id, val: None, chk: Some(checked.contains(&id)), sel: None, extra: Default::default() });
            }
        }
        for select in mirror.elements_by_tag("select") {
            if let Some(i) = Self::options_of(mirror, select).iter().position(|o| selected.contains(o)) {
                out.inputs.insert(select, InputState { id: select, val: None, chk: None, sel: Some(i), extra: Default::default() });
            }
        }
        for (id, url) in sources {
            match mirror.tag(id).map(|t| t.to_ascii_lowercase()).as_deref() {
                Some("img") if is_http(&url) => {
                    out.current_src.insert(id, url);
                }
                Some("video" | "audio") => {
                    out.media_src.insert(id, url);
                }
                _ => {}
            }
        }
        for (id, x, y) in scrolls {
            // The root scroller's offset is the window scroll (recorded as `scroll`); a
            // scrolling <body> (or an html that differs) is a box of its own.
            if mirror.tag(id) == Some("html") && (x, y) == self.win_scroll {
                continue;
            }
            out.el_scroll.insert(id, (x, y));
        }
        out.sizes = sizes.into_iter().map(|(id, w, h)| (id, (w, h))).collect();
        out
    }

    fn options_of(mirror: &Mirror, select: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack: Vec<u32> = mirror
            .nodes
            .get(&select)
            .map(|n| n.children.iter().rev().copied().collect())
            .unwrap_or_default();
        while let Some(id) = stack.pop() {
            match mirror.tag(id).map(|t| t.to_ascii_lowercase()) {
                Some(t) if t == "option" => out.push(id),
                Some(t) if t == "optgroup" => {
                    if let Some(n) = mirror.nodes.get(&id) {
                        stack.extend(n.children.iter().rev().copied());
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// A request ended. One whose start was never reported was in flight when we attached: its
    /// response went unseen, so its renderer is asked for the resource.
    fn note_finished(&mut self, session: Option<&str>, request: &str, method: &str) {
        let ours = self.requested.remove(&format!("{}|{request}", session.unwrap_or("")));
        if !ours && method == "Network.loadingFinished" {
            self.sweep.insert(session.map(str::to_string));
        }
    }

    /// Asks the browser for a resource the page loaded and its renderer no longer holds: Blink
    /// drops the bytes of fonts and media once it decoded them. The browser's own loader answers
    /// from its cache under the page's partition, and asks the server again only when the cache
    /// may not (`no-store`). Without `includeCredentials` it sends cookies to the page's own
    /// origin alone (the fetch standard's "same-origin", also across redirects).
    fn load_resource(res: Resource) -> CdpCommand {
        let session = res.session.clone();
        CdpCommand::new(
            "Network.loadNetworkResource",
            json!({ "frameId": res.frame, "url": res.url, "options": { "disableCache": false, "includeCredentials": false } }),
            Followup::ResourceLoad { res },
        )
        .on(session.as_deref())
    }

    fn next_chunk(res: Resource, stream: String, bytes: Vec<u8>) -> CdpCommand {
        let session = res.session.clone();
        CdpCommand::new("IO.read", json!({ "handle": stream, "size": 1 << 20 }), Followup::ResourceChunk { res, stream, bytes })
            .on(session.as_deref())
    }

    /// `got` bytes (at least) where the page had loaded `res.size`: not what it shows.
    fn other_bytes(&mut self, res: Resource, got: u64) {
        if res.kind == "Media" && got > res.size {
            // It played from a part of the file; it never had all of it.
            self.unfinished.insert(res.url, res.size);
        } else {
            self.lost.insert(res.url, format!("the server now answers with other bytes ({got}, the page had loaded {})", res.size));
        }
    }

    /// Resources the page loaded whose bytes the browser could not give again, with the reason.
    pub fn lost(&self) -> &BTreeMap<String, String> {
        &self.lost
    }

    /// A request (key `prefix` + its id) was redirected: the URL it left is one of its URLs.
    fn note_redirect(&mut self, prefix: String, p: &Value) {
        let from = str_at(p, "/redirectResponse/url");
        if is_http(&from) {
            self.redirected_from.entry(prefix + &str_at(p, "/requestId")).or_default().push(from);
        }
    }

    fn store_body(&mut self, res: &Value, key: &str, url: String, mime: Option<&str>, _res_type: &str) {
        let Some(body) = res.get(key).and_then(|b| b.as_str()) else {
            return;
        };
        let is_b64 = res.get("base64Encoded").and_then(|b| b.as_bool()).unwrap_or(false);
        let bytes = if is_b64 {
            match base64::engine::general_purpose::STANDARD.decode(body) {
                Ok(b) => b,
                Err(_) => return,
            }
        } else {
            body.as_bytes().to_vec()
        };
        let mime = infer_mime(&url, mime, &bytes);
        self.emit_asset(url, &mime, bytes);
    }

    /// Ends the recording after the final state read (see [`Self::finalize_commands`]): emits
    /// anything still pending, then `on_end` with the metadata and the final state, which
    /// sinks use to self-check the stream.
    pub fn end(&mut self, now_ms: u64) {
        // Reads still in flight can no longer complete: whatever waited behind them (logs,
        // scrolls, inputs, ...) is emitted, never dropped.
        self.read = None;
        self.subtree = None;
        self.building = None;
        self.scroll_t = None;
        self.flush_held();
        let now = self.stamp(now_ms);
        // A document never shown (e.g. stopped during load) is shown as it is now.
        if self.mirror.root.is_some() && !self.shown_current() {
            self.emit_kf(KfReason::NewDocument, now);
        }
        let final_frame = self.current_frame();
        let url = Some(self.mirror.document_url())
            .filter(|u| !u.is_empty() && u != "about:blank")
            .or_else(|| (!self.nav_url.is_empty()).then(|| self.nav_url.clone()))
            .unwrap_or_else(|| self.opts.url.clone().unwrap_or_default());
        let title = self.mirror.title();
        let viewport = self.vp();
        // Nothing is fabricated: if no state was ever read the stream has no keyframe, and
        // hosts must treat the recording as failed (see `has_keyframe`).
        let origin = self.origin_t.unwrap_or(now);
        let mut pages = std::mem::take(&mut self.pages);
        for p in &mut pages {
            p.t = p.t.saturating_sub(origin);
        }
        if pages.is_empty() {
            pages.push(PageEntry { t: 0, url: url.clone(), title: title.clone(), epoch: 0, extra: Default::default() });
        }
        let mut markers = std::mem::take(&mut self.markers);
        for m in &mut markers {
            m.t = m.t.saturating_sub(origin);
        }
        let meta = DcastMeta {
            created_at: self.created_at.clone(),
            generator: format!("domcast/{}", env!("CARGO_PKG_VERSION")),
            title,
            url,
            viewport,
            color_scheme: self.opts.color_scheme,
            duration_ms: now.saturating_sub(origin).max(self.last_emit_t).max(self.last_media_t),
            pages,
            markers,
            extra: Default::default(),
        };
        let epoch = self.epoch;
        // The final state is clipped as the events were, so the self-check compares like with like.
        let final_frame = final_frame.map(|mut f| {
            domcast_format::clip_tree(&mut f.tree, 1, &mut |_, _| {});
            f
        });
        self.sink.on_end(meta, final_frame.map(|f| (epoch, f)));
    }
}

/// Fractional (0..1) position of viewport point `x,y` inside a `DOM.getBoxModel` border box.
/// Roles accepted from an explicit `role` attribute when the AX tree cannot be asked.
const ROLES: &[&str] = &[
    "button", "link", "checkbox", "radio", "switch", "tab", "menuitem", "menuitemcheckbox",
    "menuitemradio", "option", "textbox", "searchbox", "combobox", "slider", "spinbutton",
    "listitem", "treeitem", "gridcell", "row", "heading", "img", "dialog", "navigation",
];

/// Centre of a `DOM.getBoxModel` border box.
fn box_center(r: &Value) -> Option<(f64, f64)> {
    let quad: Vec<f64> = r.pointer("/model/border")?.as_array()?.iter().filter_map(|v| v.as_f64()).collect();
    (quad.len() == 8).then(|| ((quad[0] + quad[2] + quad[4] + quad[6]) / 4.0, (quad[1] + quad[3] + quad[5] + quad[7]) / 4.0))
}

fn box_fraction(r: &Value, x: f64, y: f64) -> Option<(f64, f64)> {
    let quad: Vec<f64> = r.pointer("/model/border")?.as_array()?.iter().filter_map(|v| v.as_f64()).collect();
    if quad.len() != 8 {
        return None;
    }
    let xs = [quad[0], quad[2], quad[4], quad[6]];
    let ys = [quad[1], quad[3], quad[5], quad[7]];
    let (x0, x1) = (xs.iter().copied().fold(f64::MAX, f64::min), xs.iter().copied().fold(f64::MIN, f64::max));
    let (y0, y1) = (ys.iter().copied().fold(f64::MAX, f64::min), ys.iter().copied().fold(f64::MIN, f64::max));
    if x1 - x0 <= 0.0 || y1 - y0 <= 0.0 {
        return None;
    }
    let round = |v: f64| (v.clamp(0.0, 1.0) * 10_000.0).round() / 10_000.0;
    Some((round((x - x0) / (x1 - x0)), round((y - y0) / (y1 - y0))))
}

/// What a sensitive field's value becomes, wherever it appears (attribute or live value): the
/// same dots whatever was typed, so neither the value nor its length is recorded. An empty field
/// stays empty: it shows no dots, and its placeholder.
pub(crate) fn mask(val: &str) -> &'static str {
    if val.is_empty() { "" } else { "••••" }
}

/// Passwords, payment card fields and one-time codes: never recorded.
pub(crate) fn is_sensitive_field(mirror: &Mirror, id: u32) -> bool {
    super::mirror::is_sensitive(mirror.attr(id, "type"), mirror.attr(id, "autocomplete"))
}

/// Auto-attach child targets (out-of-process iframes) flattened onto this connection, paused
/// until their capture setup ran.
/// Parents (in a `.dcast` tree) of the nodes with `ids`.
fn parents_of(root: &DomNode, ids: &HashSet<u32>) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if let DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } = n {
            for c in children {
                if ids.contains(&c.id()) {
                    out.push(n.id());
                }
                stack.push(c);
            }
        }
    }
    out
}

/// Ids of a `.dcast` subtree (frame documents excluded: they have their own id space use).
fn collect_ids(n: &DomNode, out: &mut HashSet<u32>) {
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        out.insert(n.id());
        if let DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } = n {
            stack.extend(children);
        }
    }
}

/// Detaches (topmost) nodes whose id is in `ids` but which lie outside the subtrees rooted at
/// `fresh` ids; returns their ids.
fn remove_stale(root: &mut DomNode, ids: &HashSet<u32>, fresh: &HashSet<u32>) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack: Vec<&mut DomNode> = vec![root];
    while let Some(n) = stack.pop() {
        if fresh.contains(&n.id()) {
            continue;
        }
        if let DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } = n {
            children.retain(|c| {
                let stale = ids.contains(&c.id()) && !fresh.contains(&c.id());
                if stale {
                    out.push(c.id());
                }
                !stale
            });
            stack.extend(children.iter_mut());
        }
    }
    out
}

/// Elements with live values a subtree read must read (value, checked, selection, currentSrc).
/// A `CSS.getComputedStyleForNode` result as property -> value.
fn computed_style(r: &Value) -> HashMap<String, String> {
    r.get("computedStyle")
        .and_then(|c| c.as_array())
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p.get("name")?.as_str()?.to_string(), p.get("value")?.as_str()?.to_string())))
        .collect()
}

/// Form fields: their values change without an event when a script sets them.
fn is_form_value(tag: &str) -> bool {
    matches!(tag.to_ascii_lowercase().as_str(), "input" | "textarea" | "select")
}

fn is_value_bearing(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "input" | "textarea" | "select" | "img" | "video" | "audio"
    )
}

fn auto_attach_params() -> Value {
    json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true })
}

const PAGE_FACTS_JS: &str = r#"(() => {
  const h = document.documentElement, g = Math.max(innerWidth - h.clientWidth, innerWidth - h.getBoundingClientRect().width);
  const fonts = new Set();
  const walk = (w) => {
    try { for (const f of w.document.fonts) if (f.status === 'loaded') fonts.add(f.family.replace(/^(["'])(.*)\1$/, '$2')); } catch { return; }
    for (let i = 0; i < w.length; i++) walk(w[i]);
  };
  walk(window);
  return { w: g > 0 && g <= 30 ? Math.round(g) : 0, fonts: [...fonts].sort() };
})()"#;

fn str_at(v: &Value, ptr: &str) -> String {
    v.pointer(ptr).and_then(|v| v.as_str()).unwrap_or("").to_string()
}

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn is_non_asset_type(res_type: &str) -> bool {
    matches!(res_type, "Document" | "Script" | "XHR" | "Fetch" | "WebSocket" | "EventSource")
}

/// A `Network.responseReceived` whose body is the resource (2xx, or a revalidated 304), not an
/// error page: only those are what the browser loaded.
fn is_success(p: &Value) -> bool {
    let status = p.pointer("/response/status").and_then(|s| s.as_u64()).unwrap_or(0);
    match status {
        // A range response is the resource only if the range is all of it.
        206 => is_whole_range(p),
        _ => (200..300).contains(&status) || status == 304,
    }
}

/// `Content-Range: bytes 0-(N-1)/N`: a 206 that carries the whole resource.
fn is_whole_range(p: &Value) -> bool {
    let range = p
        .pointer("/response/headers")
        .and_then(|h| h.as_object())
        .and_then(|h| h.iter().find(|(k, _)| k.eq_ignore_ascii_case("content-range")))
        .and_then(|(_, v)| v.as_str())
        .unwrap_or("");
    let Some((span, total)) = range.trim().strip_prefix("bytes ").and_then(|r| r.split_once('/')) else {
        return false;
    };
    let (Some((start, end)), Ok(total)) = (span.split_once('-'), total.trim().parse::<u64>()) else {
        return false;
    };
    start.trim() == "0" && end.trim().parse::<u64>().is_ok_and(|e| e + 1 == total)
}

fn collect_frame_resources(session: Option<&str>, frame_tree: &Value, out: &mut Vec<Resource>) {
    let frame_id = str_at(frame_tree, "/frame/id");
    for r in frame_tree.get("resources").and_then(|v| v.as_array()).into_iter().flatten() {
        let url = str_at(r, "/url");
        // A failed or cancelled load rendered nothing: it is not an asset.
        let failed = r.get("failed").and_then(|f| f.as_bool()) == Some(true) || r.get("canceled").and_then(|f| f.as_bool()) == Some(true);
        if !url.is_empty() && !failed {
            out.push(Resource {
                session: session.map(str::to_string),
                frame: frame_id.clone(),
                url,
                kind: str_at(r, "/type"),
                mime: str_at(r, "/mimeType"),
                size: r.get("contentSize").and_then(|s| s.as_f64()).unwrap_or(0.0) as u64,
            });
        }
    }
    for c in frame_tree.get("childFrames").and_then(|v| v.as_array()).into_iter().flatten() {
        collect_frame_resources(session, c, out);
    }
}

#[cfg(feature = "tiles")]
fn native_tiles(budget: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>) -> Option<TileCapture> {
    let opts = budget.map(domcast_tiles::TileOpts::live).unwrap_or_default();
    Some(TileCapture::new(opts, Box::new(domcast_tiles::vp9::Vp9)))
}

#[cfg(not(feature = "tiles"))]
fn native_tiles(_budget: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>) -> Option<TileCapture> {
    None
}

/// Sets the platform font rules of every frame in `n` (`fonts`, by `#f` node); returns the
/// frames' nodes.
fn set_frame_fonts(n: &mut DomNode, fonts: &BTreeMap<u32, String>) -> Vec<u32> {
    let mut out = Vec::new();
    let mut todo = vec![n];
    while let Some(n) = todo.pop() {
        match n {
            DomNode::Element { children, .. } | DomNode::ShadowRoot { children, .. } => todo.extend(children),
            DomNode::Frame { id, frame } => {
                frame.fonts = fonts.get(id).cloned();
                out.push(*id);
                todo.push(&mut frame.tree);
            }
            _ => {}
        }
    }
    out
}

/// The family names a stylesheet's `@font-face` rules define, lowercase.
fn font_face_families(css: &str) -> Vec<String> {
    let mut out = Vec::new();
    let lower = css.to_ascii_lowercase();
    let mut at = 0;
    while let Some(i) = lower[at..].find("@font-face") {
        let start = at + i;
        let end = lower[start..].find('}').map_or(lower.len(), |e| start + e);
        let block = &css[start..end];
        if let Some(f) = block.to_ascii_lowercase().find("font-family")
            && let Some(colon) = block[f..].find(':')
        {
            let v = &block[f + colon + 1..];
            let v = &v[..v.find(';').unwrap_or(v.len())];
            out.extend(super::fonts::families(v).into_iter().map(|n| n.to_ascii_lowercase()));
        }
        at = end.max(start + 1);
    }
    out
}
